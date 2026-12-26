//! 保管库单写队列：串行执行写入，保存成功后发布快照并递增本地修订号。
//! 工作线程独占存储与密钥，不访问凭据、网络或界面。

use std::sync::mpsc::{sync_channel, Receiver as StdReceiver, SyncSender, TrySendError};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use async_channel::{bounded, Receiver, Sender};
#[cfg(test)]
use keyden_core::base32;
use keyden_core::crypto::KEY_LEN;
pub use keyden_core::models::BatchStats;
use keyden_core::models::{Token, Vault, VaultError};
use keyden_core::store::VaultStore;

const QUEUE_CAPACITY: usize = 32;
pub(crate) const MAX_BATCH_TOKENS: usize = 4096;
const THREAD_NAME: &str = "keyden-vault-writer";

const ERR_STALE: &str = "stale";
const ERR_DUPLICATE: &str = "duplicate";
const ERR_INVALID_SECRET: &str = "invalid secret";
const ERR_NOT_FOUND: &str = "not found";
const ERR_INVALID_MOVE: &str = "invalid move";
const ERR_SAVE_FAILED: &str = "save failed";
const ERR_VERSION_OVERFLOW: &str = "version overflow";
const ERR_REVISION_OVERFLOW: &str = "revision overflow";
const ERR_BATCH_TOO_LARGE: &str = "batch too large";
const ERR_QUEUE_FULL: &str = "queue full";
const ERR_CLOSED: &str = "writer closed";
const ERR_START_FAILED: &str = "writer start failed";
const ERR_THREAD_FAILED: &str = "writer thread failed";

/// 已提交保管库快照与独立本地修订号
#[derive(Clone)]
pub struct Snapshot {
    pub vault: Arc<Vault>,
    pub revision: u64,
}

/// 写入操作
pub enum Change {
    Add(Token),
    Update(Token),
    Delete(String),
    TogglePin(String),
    Move {
        source: String,
        target: String,
        after: bool,
    },
    Clear,
    ReplaceRemote(Vault),
    Batch {
        tokens: Vec<Token>,
        per_token_version: bool,
    },
}

/// 提交结果
pub struct Commit {
    pub snapshot: Snapshot,
    pub schedule_push: bool,
    pub batch: Option<BatchStats>,
}

struct Job {
    expected: u64,
    change: Change,
    reply: Sender<Result<Commit, String>>,
}

/// 保管库单写队列句柄
pub struct Writer {
    sender: Option<SyncSender<Job>>,
    handle: Option<JoinHandle<Result<(), String>>>,
}

impl Writer {
    /// 启动有名单写线程，初始修订号为 0
    pub fn start(
        store: VaultStore,
        key: [u8; KEY_LEN],
        vault: Vault,
    ) -> Result<(Self, Snapshot), String> {
        let (sender, jobs) = sync_channel::<Job>(QUEUE_CAPACITY);
        let snapshot = Snapshot {
            vault: Arc::new(vault),
            revision: 0,
        };
        let initial = snapshot.vault.clone();
        let handle = thread::Builder::new()
            .name(THREAD_NAME.to_owned())
            .spawn(move || run_worker(store, key, initial, jobs))
            .map_err(|_| ERR_START_FAILED.to_owned())?;
        Ok((
            Self {
                sender: Some(sender),
                handle: Some(handle),
            },
            snapshot,
        ))
    }

    /// 提交变更；队列满或写入端已关闭时同步报错
    pub fn submit(
        &self,
        expected: u64,
        change: Change,
    ) -> Result<Receiver<Result<Commit, String>>, String> {
        let (reply_tx, reply_rx) = bounded::<Result<Commit, String>>(1);
        let job = Job {
            expected,
            change,
            reply: reply_tx,
        };
        let sender = self.sender.as_ref().ok_or_else(|| ERR_CLOSED.to_owned())?;
        match sender.try_send(job) {
            Ok(()) => Ok(reply_rx),
            Err(TrySendError::Full(_)) => Err(ERR_QUEUE_FULL.to_owned()),
            Err(TrySendError::Disconnected(_)) => Err(ERR_CLOSED.to_owned()),
        }
    }

    /// 关闭发送端，排空队列后等待工作线程结束
    pub fn shutdown(&mut self) -> Result<(), String> {
        self.sender.take();
        match self.handle.take() {
            Some(handle) => handle.join().map_err(|_| ERR_THREAD_FAILED.to_owned())?,
            None => Ok(()),
        }
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        if self.shutdown().is_err() {
            eprintln!("vault writer shutdown failed");
        }
    }
}

fn run_worker(
    store: VaultStore,
    key: [u8; KEY_LEN],
    initial: Arc<Vault>,
    jobs: StdReceiver<Job>,
) -> Result<(), String> {
    let mut snapshot = Snapshot {
        vault: initial,
        revision: 0,
    };
    // 退出时 UI 可能尚未消费回执。只有真正写盘成功才能清除上次落盘错误。
    let mut write_status = Ok(());
    while let Ok(job) = jobs.recv() {
        let Job {
            expected,
            change,
            reply,
        } = job;
        let result = apply(&store, &key, &mut snapshot, expected, change);
        match &result {
            Err(error) if error == ERR_SAVE_FAILED => write_status = Err(error.clone()),
            Ok(commit) if commit.snapshot.revision != expected => write_status = Ok(()),
            _ => {}
        }
        // 接收端可能已放弃等待，但提交结果仍已生效
        let _ = reply.try_send(result);
    }
    write_status
}

fn apply(
    store: &VaultStore,
    key: &[u8; KEY_LEN],
    snapshot: &mut Snapshot,
    expected: u64,
    change: Change,
) -> Result<Commit, String> {
    // 旧修订直接拒绝，不克隆也不触碰磁盘
    if expected != snapshot.revision {
        return Err(ERR_STALE.to_owned());
    }
    match change {
        // 批处理单独分派，统计与版本递增规则不同于普通写入
        Change::Batch {
            tokens,
            per_token_version,
        } => apply_batch(store, key, snapshot, tokens, per_token_version),
        Change::ReplaceRemote(remote) => {
            let mut candidate = remote;
            let next_revision = snapshot
                .revision
                .checked_add(1)
                .ok_or_else(|| ERR_REVISION_OVERFLOW.to_owned())?;
            store
                .save_with_key(&mut candidate, key, false)
                .map_err(|_| ERR_SAVE_FAILED.to_owned())?;
            snapshot.vault = Arc::new(candidate);
            snapshot.revision = next_revision;
            Ok(Commit {
                snapshot: snapshot.clone(),
                schedule_push: false,
                batch: None,
            })
        }
        other => {
            if snapshot.vault.vault_version == i64::MAX {
                return Err(ERR_VERSION_OVERFLOW.to_owned());
            }
            let next_revision = snapshot
                .revision
                .checked_add(1)
                .ok_or_else(|| ERR_REVISION_OVERFLOW.to_owned())?;
            let mut candidate = prepare_change(&snapshot.vault, other)?;
            store
                .save_with_key(&mut candidate, key, true)
                .map_err(|_| ERR_SAVE_FAILED.to_owned())?;
            // 仅在保存成功后交换快照并递增本地修订号
            snapshot.vault = Arc::new(candidate);
            snapshot.revision = next_revision;
            Ok(Commit {
                snapshot: snapshot.clone(),
                schedule_push: true,
                batch: None,
            })
        }
    }
}

/// 批量新增：按传入顺序判定，仅成功项进入候选；零成功不写盘不递增修订
fn apply_batch(
    store: &VaultStore,
    key: &[u8; KEY_LEN],
    snapshot: &mut Snapshot,
    tokens: Vec<Token>,
    per_token_version: bool,
) -> Result<Commit, String> {
    if tokens.len() > MAX_BATCH_TOKENS {
        return Err(ERR_BATCH_TOO_LARGE.to_owned());
    }
    let (candidate, stats) = snapshot.vault.stage_batch(tokens);
    let Some(mut candidate) = candidate else {
        return Ok(Commit {
            snapshot: snapshot.clone(),
            schedule_push: false,
            batch: Some(stats),
        });
    };
    let added_count = stats.added.len();
    let delta = if per_token_version {
        added_count as i64
    } else {
        1
    };
    // 先预检版本与修订号溢出，失败不触碰快照与磁盘
    let next_version = snapshot
        .vault
        .vault_version
        .checked_add(delta)
        .ok_or_else(|| ERR_VERSION_OVERFLOW.to_owned())?;
    let next_revision = snapshot
        .revision
        .checked_add(1)
        .ok_or_else(|| ERR_REVISION_OVERFLOW.to_owned())?;
    // save_with_key 固定递增 1；先预置为 delta-1，保持一次原子写入与 updated_at 更新
    candidate.vault_version = next_version - 1;
    store
        .save_with_key(&mut candidate, key, true)
        .map_err(|_| ERR_SAVE_FAILED.to_owned())?;
    snapshot.vault = Arc::new(candidate);
    snapshot.revision = next_revision;
    Ok(Commit {
        snapshot: snapshot.clone(),
        schedule_push: true,
        batch: Some(stats),
    })
}

/// 提交前旧快照保持可读。先校验操作，再只复制新快照仍使用的记录。
fn prepare_change(vault: &Vault, change: Change) -> Result<Vault, String> {
    let rows = &vault.tokens;
    let mut draft = Vault {
        tokens: Vec::new(),
        ..*vault
    };
    let index_of = |id: &str| rows.iter().position(|item| item.id == id);
    match change {
        Change::Add(token) => return vault.stage_add(token).map_err(edit_error),
        Change::Update(token) => return vault.stage_update(token).map_err(edit_error),
        Change::Delete(id) => return vault.stage_delete(&id).map_err(edit_error),
        Change::TogglePin(id) => {
            if index_of(&id).is_none() {
                return Err(ERR_NOT_FOUND.to_owned());
            }
            draft.tokens = rows.clone();
            draft
                .toggle_pin(&id)
                .map_err(|_| ERR_NOT_FOUND.to_owned())?;
        }
        Change::Move {
            source,
            target,
            after,
        } => {
            if source == target {
                return Err(ERR_INVALID_MOVE.to_owned());
            }
            let from = index_of(&source).ok_or_else(|| ERR_INVALID_MOVE.to_owned())?;
            let to = index_of(&target).ok_or_else(|| ERR_INVALID_MOVE.to_owned())?;
            draft.tokens = rows.clone();
            draft.move_token(from, to + usize::from(after));
        }
        Change::Clear => {}
        Change::ReplaceRemote(_) | Change::Batch { .. } => unreachable!("handled in apply"),
    }
    Ok(draft)
}

fn edit_error(error: VaultError) -> String {
    match error {
        VaultError::TokenNotFound => ERR_NOT_FOUND,
        VaultError::DuplicateToken => ERR_DUPLICATE,
        VaultError::CorruptedData => ERR_INVALID_SECRET,
        _ => ERR_SAVE_FAILED,
    }
    .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::hash_map::RandomState;
    use std::hash::{BuildHasher, Hasher};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempDir {
        path: PathBuf,
        key: [u8; KEY_LEN],
    }

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or(0);
            let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
            let random = RandomState::new().build_hasher().finish();
            let path = std::env::temp_dir().join(format!(
                "keyden-vault-writer-{}-{}-{}-{:x}",
                std::process::id(),
                nanos,
                sequence,
                random
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            let key = keyden_core::crypto::generate_key();
            Self { path, key }
        }

        fn store(&self) -> VaultStore {
            VaultStore::with_path(self.path.join("vault.enc"))
        }

        fn disk_bytes(&self) -> Vec<u8> {
            std::fs::read(self.path.join("vault.enc")).expect("read vault file")
        }

        fn load(&self) -> Vault {
            self.store()
                .load_with_key(&self.key)
                .expect("load saved vault")
        }
    }

    fn token(id: &str, issuer: &str, account: &str, secret: &str) -> Token {
        let mut value = Token::new(issuer, account, "", "JBSWY3DP");
        value.id = id.to_owned();
        value.secret = secret.to_owned();
        value
    }

    fn commit(writer: &Writer, expected: u64, change: Change) -> Commit {
        let receiver = writer.submit(expected, change).expect("submit");
        receiver.recv_blocking().expect("reply").expect("commit")
    }

    fn expect_error(writer: &Writer, expected: u64, change: Change) -> String {
        let receiver = writer.submit(expected, change).expect("submit");
        match receiver.recv_blocking().expect("reply") {
            Ok(_) => panic!("expected commit error"),
            Err(message) => message,
        }
    }

    fn assert_error_hides(message: &str, secret: &str, account: &str) {
        assert!(!message.contains(secret));
        assert!(!message.contains(account));
    }

    fn id_order(vault: &Vault) -> Vec<&str> {
        vault.tokens.iter().map(|item| item.id.as_str()).collect()
    }

    fn sort_orders(vault: &Vault) -> Vec<i32> {
        vault.tokens.iter().map(|item| item.sort_order).collect()
    }

    fn synth_secret(bytes: &[u8]) -> String {
        base32::encode(bytes)
    }

    fn batch_commit(
        writer: &Writer,
        expected: u64,
        tokens: Vec<Token>,
        per_token_version: bool,
    ) -> Commit {
        commit(
            writer,
            expected,
            Change::Batch {
                tokens,
                per_token_version,
            },
        )
    }

    #[test]
    fn commit_saves_and_reads_back() {
        let dir = TempDir::new();
        let (mut writer, initial) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        assert_eq!(initial.revision, 0);
        assert!(initial.vault.tokens.is_empty());
        assert_eq!(initial.vault.vault_version, 1);

        let mut added = token("id-1", "Issuer", "acct@example.com", "jbsw y3dp");
        added.sort_order = 77;
        added.is_pinned = true;
        let first = commit(&writer, 0, Change::Add(added));
        assert!(first.schedule_push);
        assert_eq!(first.snapshot.revision, 1);
        assert_eq!(first.snapshot.vault.vault_version, 2);
        let saved = &first.snapshot.vault.tokens[0];
        assert!(saved.id == "id-1", "token id mismatch");
        assert!(saved.secret == "JBSWY3DP", "normalized secret mismatch");
        assert_eq!(saved.sort_order, 0);
        assert!(saved.is_pinned);
        let disk = dir.load();
        assert!(disk == *first.snapshot.vault, "disk vault mismatch");

        writer.shutdown().expect("shutdown");
        assert!(writer.shutdown().is_ok());
    }

    #[test]
    fn toggle_delete_and_clear_commit() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let first = commit(
            &writer,
            0,
            Change::Add(token("id-1", "A", "a@b.c", "JBSWY3DP")),
        );
        assert_eq!(first.snapshot.revision, 1);
        let second = commit(
            &writer,
            1,
            Change::Add(token("id-2", "B", "b@b.c", "MZXW6YTBOI")),
        );
        assert_eq!(second.snapshot.revision, 2);

        let pinned = commit(&writer, 2, Change::TogglePin("id-1".to_owned()));
        assert!(pinned.schedule_push);
        assert_eq!(pinned.snapshot.revision, 3);
        assert!(pinned.snapshot.vault.tokens[0].is_pinned);
        assert!(dir.load() == *pinned.snapshot.vault, "disk vault mismatch");

        let deleted = commit(&writer, 3, Change::Delete("id-2".to_owned()));
        assert_eq!(deleted.snapshot.revision, 4);
        assert_eq!(id_order(&deleted.snapshot.vault), vec!["id-1"]);
        assert!(dir.load() == *deleted.snapshot.vault, "disk vault mismatch");

        let before = dir.disk_bytes();
        assert_eq!(
            expect_error(&writer, 4, Change::Delete("id-2".to_owned())),
            "not found"
        );
        assert_eq!(
            expect_error(&writer, 4, Change::TogglePin("missing".to_owned())),
            "not found"
        );
        assert_eq!(dir.disk_bytes(), before);

        let cleared = commit(&writer, 4, Change::Clear);
        assert_eq!(cleared.snapshot.revision, 5);
        assert!(cleared.snapshot.vault.tokens.is_empty());
        let disk = dir.load();
        assert!(disk.tokens.is_empty());
        assert!(disk == *cleared.snapshot.vault, "disk vault mismatch");
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn failure_keeps_old_state_and_allows_retry() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let first = commit(
            &writer,
            0,
            Change::Add(token("id-1", "One", "one@example.com", "JBSWY3DP")),
        );
        assert_eq!(first.snapshot.revision, 1);
        let before = dir.disk_bytes();

        let mut duplicate = token("id-2", "Two", "two@example.com", "MZXW6YTBOI");
        duplicate.secret = "jbsw y3dp".to_owned();
        let err = expect_error(&writer, 1, Change::Add(duplicate));
        assert_eq!(err, "duplicate");
        assert_error_hides(&err, "jbsw y3dp", "two@example.com");
        assert_error_hides(&err, "JBSWY3DP", "two@example.com");
        assert_eq!(dir.disk_bytes(), before);

        let mut invalid = token("id-3", "Three", "three@example.com", "MZXW6YTBOI");
        invalid.secret = "bad?secret".to_owned();
        let err = expect_error(&writer, 1, Change::Add(invalid));
        assert_eq!(err, "invalid secret");
        assert_error_hides(&err, "bad?secret", "three@example.com");
        assert_eq!(dir.disk_bytes(), before);

        // 失败不消耗修订号，同一 expected 可直接重试
        let retried = commit(
            &writer,
            1,
            Change::Add(token("id-2", "Two", "two@example.com", "mzxw6ytb oi")),
        );
        assert_eq!(retried.snapshot.revision, 2);
        assert_eq!(retried.snapshot.vault.vault_version, 3);
        assert_eq!(retried.snapshot.vault.tokens.len(), 2);
        assert!(
            retried.snapshot.vault.tokens[1].secret == "MZXW6YTBOI",
            "normalized secret mismatch"
        );
        assert!(dir.load() == *retried.snapshot.vault, "disk vault mismatch");
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn shutdown_reports_failed_write_even_when_reply_was_dropped() {
        let dir = TempDir::new();
        let blocked = dir.path.join("blocked");
        std::fs::write(&blocked, b"x").unwrap();
        let store = VaultStore::with_path(blocked.join("vault.enc"));
        let (mut writer, _) = Writer::start(store, dir.key, Vault::new()).unwrap();
        drop(
            writer
                .submit(
                    0,
                    Change::Add(token("one", "A", "B", &synth_secret(b"fixture"))),
                )
                .unwrap(),
        );
        assert_eq!(writer.shutdown().unwrap_err(), ERR_SAVE_FAILED);
        assert!(writer.shutdown().is_ok());
    }

    #[test]
    fn large_batch_keeps_order_and_single_commit() {
        let dir = TempDir::new();
        let mut vault = Vault::new();
        let mut all: Vec<_> = (0..5096usize)
            .map(|i| {
                token(
                    &i.to_string(),
                    "test",
                    "fixture",
                    &synth_secret(&i.to_le_bytes()),
                )
            })
            .collect();
        let batch = all.split_off(1000);
        vault.tokens = all;
        let (mut writer, _) = Writer::start(dir.store(), dir.key, vault).unwrap();
        let start = std::time::Instant::now();
        let commit = batch_commit(&writer, 0, batch, false);
        eprintln!("large_batch_elapsed={:?}", start.elapsed());
        assert_eq!(commit.batch.unwrap().added, (0..4096).collect::<Vec<_>>());
        assert_eq!(commit.snapshot.revision, 1);
        assert_eq!(commit.snapshot.vault.vault_version, 2);
        for (index, token) in commit.snapshot.vault.tokens.iter().enumerate().skip(1000) {
            assert_eq!(token.id, index.to_string());
            assert_eq!(token.sort_order, index as i32);
        }
        assert_eq!(dir.load().tokens.len(), 5096);
        writer.shutdown().unwrap();
    }

    #[test]
    fn save_failure_keeps_state_and_retries_after_fix() {
        let dir = TempDir::new();
        let blocked = dir.path.join("blocked");
        std::fs::write(&blocked, b"x").expect("create blocking file");
        let store = VaultStore::with_path(blocked.join("vault.enc"));
        let (mut writer, initial) =
            Writer::start(store, dir.key, Vault::new()).expect("start writer");
        assert_eq!(initial.revision, 0);

        let err = expect_error(
            &writer,
            0,
            Change::Add(token("id-1", "A", "a@b.c", "JBSWY3DP")),
        );
        assert_eq!(err, "save failed");
        assert!(!blocked.join("vault.enc").exists());

        std::fs::rename(&blocked, dir.path.join("blocked-backup"))
            .expect("move blocking file aside");
        std::fs::create_dir_all(&blocked).expect("create parent dir");
        let retried = commit(
            &writer,
            0,
            Change::Add(token("id-1", "A", "a@b.c", "JBSWY3DP")),
        );
        assert_eq!(retried.snapshot.revision, 1);
        assert_eq!(retried.snapshot.vault.vault_version, 2);
        let loaded = VaultStore::with_path(blocked.join("vault.enc"))
            .load_with_key(&dir.key)
            .expect("load after retry");
        assert!(loaded == *retried.snapshot.vault, "disk vault mismatch");
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn stale_expected_is_rejected_before_validation_or_save() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let first = commit(
            &writer,
            0,
            Change::Add(token("id-1", "A", "a@b.c", "JBSWY3DP")),
        );
        assert_eq!(first.snapshot.revision, 1);
        let before = dir.disk_bytes();

        let mut invalid = token("id-x", "X", "x@b.c", "MZXW6YTBOI");
        invalid.secret = "bad?secret".to_owned();
        assert_eq!(expect_error(&writer, 0, Change::Add(invalid)), "stale");
        assert_eq!(
            expect_error(
                &writer,
                99,
                Change::Add(token("id-2", "B", "b@b.c", "MZXW6YTBOI"))
            ),
            "stale"
        );
        assert_eq!(dir.disk_bytes(), before);

        let second = commit(
            &writer,
            1,
            Change::Add(token("id-2", "B", "b@b.c", "MZXW6YTBOI")),
        );
        assert_eq!(second.snapshot.revision, 2);
        assert_eq!(second.snapshot.vault.tokens.len(), 2);
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn remote_replace_preserves_version_and_skips_push() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let local = commit(
            &writer,
            0,
            Change::Add(token("id-local", "Local", "l@b.c", "JBSWY3DP")),
        );
        assert_eq!(local.snapshot.revision, 1);
        assert_eq!(local.snapshot.vault.vault_version, 2);

        let remote1 = Vault {
            tokens: vec![token("id-r1", "Remote1", "r1@b.c", "MZXW6YTBOI")],
            vault_version: 7,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: 12.5,
        };
        let replaced = commit(&writer, 1, Change::ReplaceRemote(remote1.clone()));
        assert!(!replaced.schedule_push);
        assert_eq!(replaced.snapshot.revision, 2);
        assert_eq!(replaced.snapshot.vault.vault_version, 7);
        assert!(
            *replaced.snapshot.vault == remote1,
            "remote replace snapshot mismatch"
        );
        assert!(dir.load() == remote1, "remote replace disk mismatch");

        // 相同远端版本也完整替换，只递增本地修订号
        let same_version = Vault {
            tokens: vec![token("id-r2", "Remote2", "r2@b.c", "NBSWY3DP")],
            vault_version: 7,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: 13.5,
        };
        let replaced_same = commit(&writer, 2, Change::ReplaceRemote(same_version.clone()));
        assert!(!replaced_same.schedule_push);
        assert_eq!(replaced_same.snapshot.revision, 3);
        assert_eq!(replaced_same.snapshot.vault.vault_version, 7);
        assert!(
            *replaced_same.snapshot.vault == same_version,
            "remote replace snapshot mismatch"
        );
        assert!(dir.load() == same_version, "remote replace disk mismatch");

        // 更小的远端版本原样保留，不得自增
        let smaller = Vault {
            tokens: vec![token("id-r3", "Remote3", "r3@b.c", "GEZDGNBV")],
            vault_version: 3,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: 14.5,
        };
        let replaced_small = commit(&writer, 3, Change::ReplaceRemote(smaller.clone()));
        assert!(!replaced_small.schedule_push);
        assert_eq!(replaced_small.snapshot.revision, 4);
        assert_eq!(replaced_small.snapshot.vault.vault_version, 3);
        assert!(
            *replaced_small.snapshot.vault == smaller,
            "remote replace snapshot mismatch"
        );
        assert!(dir.load() == smaller, "remote replace disk mismatch");

        // 后续普通写入在远端版本基础上自增并触发推送
        let added = commit(
            &writer,
            4,
            Change::Add(token("id-r4", "LocalAgain", "r4@b.c", "JBSWY3DP")),
        );
        assert!(added.schedule_push);
        assert_eq!(added.snapshot.revision, 5);
        assert_eq!(added.snapshot.vault.vault_version, 4);
        assert!(dir.load() == *added.snapshot.vault, "disk vault mismatch");
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn move_uses_ids_and_target_index() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        commit(
            &writer,
            0,
            Change::Add(token("id-a", "A", "a@b.c", "JBSWY3DP")),
        );
        commit(
            &writer,
            1,
            Change::Add(token("id-b", "B", "b@b.c", "MZXW6YTBOI")),
        );
        commit(
            &writer,
            2,
            Change::Add(token("id-c", "C", "c@b.c", "NBSWY3DP")),
        );

        // A 拖到 C 之后：after=true 传目标原索引加一
        let moved = commit(
            &writer,
            3,
            Change::Move {
                source: "id-a".to_owned(),
                target: "id-c".to_owned(),
                after: true,
            },
        );
        assert_eq!(moved.snapshot.revision, 4);
        assert_eq!(
            id_order(&moved.snapshot.vault),
            vec!["id-b", "id-c", "id-a"]
        );
        assert_eq!(sort_orders(&moved.snapshot.vault), vec![0, 1, 2]);

        // A 拖到 B 之前：after=false 传目标原索引
        let moved_before = commit(
            &writer,
            4,
            Change::Move {
                source: "id-a".to_owned(),
                target: "id-b".to_owned(),
                after: false,
            },
        );
        assert_eq!(
            id_order(&moved_before.snapshot.vault),
            vec!["id-a", "id-b", "id-c"]
        );
        assert_eq!(sort_orders(&moved_before.snapshot.vault), vec![0, 1, 2]);

        // B 拖到 C 之后
        let moved_after = commit(
            &writer,
            5,
            Change::Move {
                source: "id-b".to_owned(),
                target: "id-c".to_owned(),
                after: true,
            },
        );
        assert_eq!(moved_after.snapshot.revision, 6);
        assert_eq!(
            id_order(&moved_after.snapshot.vault),
            vec!["id-a", "id-c", "id-b"]
        );
        assert_eq!(sort_orders(&moved_after.snapshot.vault), vec![0, 1, 2]);
        assert!(
            dir.load() == *moved_after.snapshot.vault,
            "disk vault mismatch"
        );

        let before = dir.disk_bytes();
        assert_eq!(
            expect_error(
                &writer,
                6,
                Change::Move {
                    source: "id-a".to_owned(),
                    target: "id-a".to_owned(),
                    after: false,
                }
            ),
            "invalid move"
        );
        assert_eq!(
            expect_error(
                &writer,
                6,
                Change::Move {
                    source: "missing".to_owned(),
                    target: "id-a".to_owned(),
                    after: false,
                }
            ),
            "invalid move"
        );
        assert_eq!(
            expect_error(
                &writer,
                6,
                Change::Move {
                    source: "id-a".to_owned(),
                    target: "missing".to_owned(),
                    after: true,
                }
            ),
            "invalid move"
        );
        assert_eq!(dir.disk_bytes(), before);

        // 失败未消耗修订号，同一 expected 仍可拖动
        let recovered = commit(
            &writer,
            6,
            Change::Move {
                source: "id-b".to_owned(),
                target: "id-a".to_owned(),
                after: false,
            },
        );
        assert_eq!(recovered.snapshot.revision, 7);
        assert_eq!(
            id_order(&recovered.snapshot.vault),
            vec!["id-b", "id-a", "id-c"]
        );
        assert_eq!(sort_orders(&recovered.snapshot.vault), vec![0, 1, 2]);
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn duplicate_checks_and_update_preservation() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        commit(
            &writer,
            0,
            Change::Add(token("id-1", "One", "one@example.com", "JBSWY3DP")),
        );
        commit(
            &writer,
            1,
            Change::Add(token("id-2", "Two", "two@example.com", "MZXW6YTBOI")),
        );
        commit(
            &writer,
            2,
            Change::Add(token("id-3", "Three", "three@example.com", "NBSWY3DP")),
        );
        let pinned = commit(&writer, 3, Change::TogglePin("id-1".to_owned()));
        assert_eq!(pinned.snapshot.revision, 4);
        assert!(pinned.snapshot.vault.tokens[0].is_pinned);
        let before = dir.disk_bytes();

        // 更新为其他 ID 已有密钥：拒绝且不写盘
        let mut conflict = token("id-1", "Changed", "changed@example.com", "GEZDGNBV");
        conflict.secret = "mzxw6ytb oi".to_owned();
        conflict.sort_order = 99;
        conflict.is_pinned = false;
        let err = expect_error(&writer, 4, Change::Update(conflict));
        assert_eq!(err, "duplicate");
        assert_error_hides(&err, "mzxw6ytb oi", "changed@example.com");
        assert_eq!(dir.disk_bytes(), before);

        // 更新为不可解码密钥：拒绝且不写盘
        let mut invalid = token("id-1", "Changed", "changed@example.com", "GEZDGNBV");
        invalid.secret = "not-base32!".to_owned();
        let err = expect_error(&writer, 4, Change::Update(invalid));
        assert_eq!(err, "invalid secret");
        assert_error_hides(&err, "not-base32!", "changed@example.com");
        assert_eq!(dir.disk_bytes(), before);

        // 更新不存在 ID：拒绝
        let missing = token("missing", "Missing", "m@example.com", "GEZDGNBV");
        assert_eq!(
            expect_error(&writer, 4, Change::Update(missing)),
            "not found"
        );
        assert_eq!(dir.disk_bytes(), before);

        // 合法更新保留原 sort_order 与 is_pinned，并规范化新密钥
        let mut updated = token("id-1", "Updated", "updated@example.com", "GEZDGNBV");
        updated.secret = "gezd gnbv".to_owned();
        updated.sort_order = 88;
        updated.is_pinned = false;
        let saved = commit(&writer, 4, Change::Update(updated));
        assert!(saved.schedule_push);
        assert_eq!(saved.snapshot.revision, 5);
        let record = &saved.snapshot.vault.tokens[0];
        assert!(record.id == "id-1", "token id mismatch");
        assert!(record.issuer == "Updated", "token issuer mismatch");
        assert!(
            record.account == "updated@example.com",
            "token account mismatch"
        );
        assert!(record.secret == "GEZDGNBV", "normalized secret mismatch");
        assert_eq!(record.sort_order, 0);
        assert!(record.is_pinned);
        assert!(dir.load() == *saved.snapshot.vault, "disk vault mismatch");

        // 新增与已有（更新后）密钥重复：拒绝
        let mut dup_add = token("id-4", "Four", "four@example.com", "JBSWY3DP");
        dup_add.secret = "gezd gnbv".to_owned();
        let before_dup = dir.disk_bytes();
        assert_eq!(expect_error(&writer, 5, Change::Add(dup_add)), "duplicate");
        assert_eq!(dir.disk_bytes(), before_dup);

        // 同 ID 更新为自身密钥不算与其他 ID 重复
        let mut self_update = token("id-1", "Self", "self@example.com", "GEZDGNBV");
        self_update.secret = "gezdgnbv".to_owned();
        self_update.sort_order = 55;
        self_update.is_pinned = false;
        let self_saved = commit(&writer, 5, Change::Update(self_update));
        assert_eq!(self_saved.snapshot.revision, 6);
        let self_record = self_saved
            .snapshot
            .vault
            .tokens
            .iter()
            .find(|item| item.id == "id-1")
            .expect("updated token");
        assert!(self_record.issuer == "Self", "token issuer mismatch");
        assert_eq!(self_record.sort_order, 0);
        assert!(self_record.is_pinned);
        assert!(
            dir.load() == *self_saved.snapshot.vault,
            "disk vault mismatch"
        );
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn version_overflow_is_reported_without_saving() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let max_remote = Vault {
            tokens: vec![token("id-max", "Max", "max@example.com", "JBSWY3DP")],
            vault_version: i64::MAX,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: 1.5,
        };
        let replaced = commit(&writer, 0, Change::ReplaceRemote(max_remote));
        assert!(!replaced.schedule_push);
        assert_eq!(replaced.snapshot.revision, 1);
        assert_eq!(replaced.snapshot.vault.vault_version, i64::MAX);
        let before = dir.disk_bytes();

        let err = expect_error(
            &writer,
            1,
            Change::Add(token("id-new", "New", "new@example.com", "MZXW6YTBOI")),
        );
        assert_eq!(err, "version overflow");
        assert_eq!(dir.disk_bytes(), before);

        let err = expect_error(&writer, 1, Change::Delete("id-max".to_owned()));
        assert_eq!(err, "version overflow");
        assert_eq!(dir.disk_bytes(), before);

        // 失败未递增修订，远端替换仍可用且保留版本
        let lower = Vault {
            tokens: vec![token("id-low", "Low", "low@example.com", "NBSWY3DP")],
            vault_version: 1,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: 2.5,
        };
        let recovered = commit(&writer, 1, Change::ReplaceRemote(lower.clone()));
        assert_eq!(recovered.snapshot.revision, 2);
        assert_eq!(recovered.snapshot.vault.vault_version, 1);
        assert!(dir.load() == lower, "remote replace disk mismatch");
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn shutdown_and_drop_drain_queue() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
        let mut replies = Vec::new();
        for index in 0..10usize {
            let secret = format!("JBSWY3D{}", alphabet[index] as char);
            let change = Change::Add(token(
                &format!("id-{index}"),
                "Drain",
                "drain@example.com",
                &secret,
            ));
            let reply = writer
                .submit(index as u64, change)
                .expect("enqueue without waiting");
            replies.push(reply);
        }
        writer.shutdown().expect("drain and join");
        for (index, reply) in replies.into_iter().enumerate() {
            let committed = reply.recv_blocking().expect("reply").expect("commit");
            assert!(committed.schedule_push);
            assert_eq!(committed.snapshot.revision, index as u64 + 1);
            assert_eq!(committed.snapshot.vault.tokens.len(), index + 1);
        }
        let disk = dir.load();
        assert_eq!(disk.tokens.len(), 10);
        assert_eq!(disk.vault_version, 11);
        // 关闭后明确拒绝新提交
        match writer.submit(10, Change::Clear) {
            Err(message) => assert_eq!(message, "writer closed"),
            Ok(_) => panic!("submit should fail after shutdown"),
        }

        // Drop 复用 shutdown：未显式关闭也应排空队列并落盘
        let drop_dir = TempDir::new();
        let (drop_writer, _) =
            Writer::start(drop_dir.store(), drop_dir.key, Vault::new()).expect("start writer");
        let mut drop_replies = Vec::new();
        for index in 0..4usize {
            let secret = format!("JBSWY3D{}", alphabet[index] as char);
            let change = Change::Add(token(
                &format!("drop-{index}"),
                "Drop",
                "drop@example.com",
                &secret,
            ));
            let reply = drop_writer.submit(index as u64, change).expect("enqueue");
            drop_replies.push(reply);
        }
        drop(drop_writer);
        for (index, reply) in drop_replies.into_iter().enumerate() {
            let committed = reply.recv_blocking().expect("reply").expect("commit");
            assert_eq!(committed.snapshot.revision, index as u64 + 1);
        }
        let drop_disk = drop_dir.load();
        assert_eq!(drop_disk.tokens.len(), 4);
        assert_eq!(drop_disk.vault_version, 5);
    }

    #[test]
    fn batch_adds_five_and_reports_two_failed() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let mut batch = Vec::new();
        for index in 0..5usize {
            batch.push(token(
                &format!("id-{index}"),
                "Batch",
                &format!("acct-{index}@example.com"),
                &synth_secret(format!("five-{index}").as_bytes()),
            ));
        }
        batch.push(token(
            "id-bad-secret",
            "Batch",
            "bad@example.com",
            "bad?secret",
        ));
        let mut bad_period = token(
            "id-bad-period",
            "Batch",
            "period@example.com",
            &synth_secret(b"bad-period"),
        );
        bad_period.period = 0;
        batch.push(bad_period);

        let committed = batch_commit(&writer, 0, batch, true);
        assert!(committed.schedule_push);
        assert_eq!(committed.snapshot.revision, 1);
        assert_eq!(committed.snapshot.vault.vault_version, 6);
        assert_eq!(committed.snapshot.vault.tokens.len(), 5);
        assert_eq!(
            committed.batch,
            Some(BatchStats {
                added: vec![0, 1, 2, 3, 4],
                duplicates: Vec::new(),
                failed: vec![5, 6],
            })
        );
        assert_eq!(
            id_order(&committed.snapshot.vault),
            vec!["id-0", "id-1", "id-2", "id-3", "id-4"]
        );
        assert_eq!(sort_orders(&committed.snapshot.vault), vec![0, 1, 2, 3, 4]);
        for index in 0..5usize {
            let expected = synth_secret(format!("five-{index}").as_bytes());
            let record = &committed.snapshot.vault.tokens[index];
            assert!(record.secret == expected, "normalized secret mismatch");
            assert_eq!(record.digits, 6);
            assert_eq!(record.period, 30);
        }
        let disk = dir.load();
        assert!(disk == *committed.snapshot.vault, "disk vault mismatch");
        assert_eq!(disk.vault_version, 6);
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn batch_import_increments_version_once() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let tokens = vec![
            token(
                "imp-1",
                "Import",
                "imp1@example.com",
                &synth_secret(b"import-one"),
            ),
            token(
                "imp-2",
                "Import",
                "imp2@example.com",
                &synth_secret(b"import-two"),
            ),
        ];
        let committed = batch_commit(&writer, 0, tokens, false);
        assert!(committed.schedule_push);
        assert_eq!(committed.snapshot.revision, 1);
        assert_eq!(committed.snapshot.vault.vault_version, 2);
        assert_eq!(committed.snapshot.vault.tokens.len(), 2);
        assert_eq!(
            committed.batch,
            Some(BatchStats {
                added: vec![0, 1],
                duplicates: Vec::new(),
                failed: Vec::new(),
            })
        );
        let disk = dir.load();
        assert!(disk == *committed.snapshot.vault, "disk vault mismatch");
        assert_eq!(disk.vault_version, 2);
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn batch_reports_vault_and_same_batch_duplicates() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let existing_secret = synth_secret(b"existing-key");
        let first = commit(
            &writer,
            0,
            Change::Add(token(
                "existing",
                "Seed",
                "seed@example.com",
                &existing_secret,
            )),
        );
        assert_eq!(first.snapshot.vault.vault_version, 2);
        assert!(first.batch.is_none());

        let new_one = synth_secret(b"new-one");
        let new_two = synth_secret(b"new-two");
        let spaced_existing = format!(" {} ", existing_secret.to_lowercase());
        let spaced_one = format!("{} ", new_one.to_lowercase());
        let tokens = vec![
            token("dup-existing", "Dup", "dup1@example.com", &spaced_existing),
            token("new-1", "New", "new1@example.com", &new_one),
            token("dup-same-batch", "Dup", "dup2@example.com", &spaced_one),
            token("new-2", "New", "new2@example.com", &new_two),
            token("dup-new-2", "Dup", "dup3@example.com", &new_two),
        ];
        let committed = batch_commit(&writer, 1, tokens, true);
        assert!(committed.schedule_push);
        assert_eq!(committed.snapshot.revision, 2);
        assert_eq!(committed.snapshot.vault.vault_version, 4);
        assert_eq!(committed.snapshot.vault.tokens.len(), 3);
        assert_eq!(
            committed.batch,
            Some(BatchStats {
                added: vec![1, 3],
                duplicates: vec![0, 2, 4],
                failed: Vec::new(),
            })
        );
        assert_eq!(
            id_order(&committed.snapshot.vault),
            vec!["existing", "new-1", "new-2"]
        );
        let disk = dir.load();
        assert!(disk == *committed.snapshot.vault, "disk vault mismatch");
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn batch_marks_invalid_fields_and_id_conflicts_as_failed() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let existing_secret = synth_secret(b"partial-existing");
        commit(
            &writer,
            0,
            Change::Add(token(
                "existing",
                "Seed",
                "seed@example.com",
                &existing_secret,
            )),
        );

        let mut bad_period = token(
            "bad-period",
            "Bad",
            "badp@example.com",
            &synth_secret(b"bad-period"),
        );
        bad_period.period = -1;
        let mut bad_digits_zero = token(
            "bad-digits-0",
            "Bad",
            "bad0@example.com",
            &synth_secret(b"bad-digits-0"),
        );
        bad_digits_zero.digits = 0;
        let mut bad_digits_high = token(
            "bad-digits-10",
            "Bad",
            "bad10@example.com",
            &synth_secret(b"bad-digits-10"),
        );
        bad_digits_high.digits = 10;
        let mut boundary = token("ok-2", "Ok", "ok2@example.com", &synth_secret(b"ok-two"));
        boundary.digits = 9;
        boundary.period = 1;
        let tokens = vec![
            token("bad-secret", "Bad", "bads@example.com", "bad?secret"),
            bad_period,
            bad_digits_zero,
            bad_digits_high,
            token("", "Bad", "empty@example.com", &synth_secret(b"empty-id")),
            token(
                "existing",
                "Conflict",
                "conflict@example.com",
                &synth_secret(b"conflict-key"),
            ),
            token("ok-1", "Ok", "ok1@example.com", &synth_secret(b"ok-one")),
            boundary,
        ];
        let committed = batch_commit(&writer, 1, tokens, true);
        assert!(committed.schedule_push);
        assert_eq!(committed.snapshot.revision, 2);
        assert_eq!(committed.snapshot.vault.vault_version, 4);
        assert_eq!(
            committed.batch,
            Some(BatchStats {
                added: vec![6, 7],
                duplicates: Vec::new(),
                failed: vec![0, 1, 2, 3, 4, 5],
            })
        );
        assert_eq!(
            id_order(&committed.snapshot.vault),
            vec!["existing", "ok-1", "ok-2"]
        );
        let disk = dir.load();
        assert!(disk == *committed.snapshot.vault, "disk vault mismatch");
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn batch_with_no_success_returns_original_snapshot_without_saving() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let existing_secret = synth_secret(b"empty-existing");
        let first = commit(
            &writer,
            0,
            Change::Add(token(
                "existing",
                "Seed",
                "seed@example.com",
                &existing_secret,
            )),
        );
        let prior_vault = first.snapshot.vault.clone();
        let before = dir.disk_bytes();

        let mut bad = token("bad", "Bad", "bad@example.com", &synth_secret(b"empty-bad"));
        bad.period = 0;
        let tokens = vec![
            token(
                "dup",
                "Dup",
                "dup@example.com",
                &synth_secret(b"empty-existing"),
            ),
            bad,
        ];
        let committed = batch_commit(&writer, 1, tokens, true);
        assert!(!committed.schedule_push);
        assert_eq!(committed.snapshot.revision, 1);
        assert_eq!(committed.snapshot.vault.vault_version, 2);
        assert!(Arc::ptr_eq(&prior_vault, &committed.snapshot.vault));
        assert_eq!(
            committed.batch,
            Some(BatchStats {
                added: Vec::new(),
                duplicates: vec![0],
                failed: vec![1],
            })
        );
        assert_eq!(dir.disk_bytes(), before);

        // 零成功不消耗 expected，可直接重试有效批次
        let retried = batch_commit(
            &writer,
            1,
            vec![token(
                "retry",
                "Retry",
                "retry@example.com",
                &synth_secret(b"empty-retry"),
            )],
            true,
        );
        assert!(retried.schedule_push);
        assert_eq!(retried.snapshot.revision, 2);
        assert_eq!(retried.snapshot.vault.vault_version, 3);
        let disk = dir.load();
        assert!(disk == *retried.snapshot.vault, "disk vault mismatch");
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn batch_version_overflow_is_rejected_before_saving() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");
        let remote = Vault {
            tokens: vec![token(
                "seed",
                "Seed",
                "seed@example.com",
                &synth_secret(b"overflow-seed"),
            )],
            vault_version: i64::MAX - 1,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: 3.5,
        };
        let replaced = commit(&writer, 0, Change::ReplaceRemote(remote));
        assert!(replaced.batch.is_none());
        assert_eq!(replaced.snapshot.revision, 1);
        let before = dir.disk_bytes();

        // 每项递增模式下成功数 2 超过 i64::MAX
        let err = expect_error(
            &writer,
            1,
            Change::Batch {
                tokens: vec![
                    token(
                        "over-1",
                        "Over",
                        "over1@example.com",
                        &synth_secret(b"overflow-one"),
                    ),
                    token(
                        "over-2",
                        "Over",
                        "over2@example.com",
                        &synth_secret(b"overflow-two"),
                    ),
                ],
                per_token_version: true,
            },
        );
        assert_eq!(err, "version overflow");
        assert_eq!(dir.disk_bytes(), before);

        // 单次递增仍可到达上限，失败未消耗 expected
        let imported = batch_commit(
            &writer,
            1,
            vec![token(
                "fit",
                "Fit",
                "fit@example.com",
                &synth_secret(b"overflow-fit"),
            )],
            false,
        );
        assert!(imported.schedule_push);
        assert_eq!(imported.snapshot.revision, 2);
        assert_eq!(imported.snapshot.vault.vault_version, i64::MAX);
        let disk = dir.load();
        assert!(disk == *imported.snapshot.vault, "disk vault mismatch");

        // 已在最大版本时即便成功数为 1 也拒绝
        let before_max = dir.disk_bytes();
        let err = expect_error(
            &writer,
            2,
            Change::Batch {
                tokens: vec![token(
                    "maxed",
                    "Max",
                    "max@example.com",
                    &synth_secret(b"overflow-maxed"),
                )],
                per_token_version: true,
            },
        );
        assert_eq!(err, "version overflow");
        assert_eq!(dir.disk_bytes(), before_max);
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn batch_save_failure_keeps_state_and_retries_after_fix() {
        let dir = TempDir::new();
        let blocked = dir.path.join("batch-blocked");
        std::fs::write(&blocked, b"x").expect("create blocking file");
        let store = VaultStore::with_path(blocked.join("vault.enc"));
        let (mut writer, initial) =
            Writer::start(store, dir.key, Vault::new()).expect("start writer");
        assert_eq!(initial.revision, 0);

        let make_tokens = || {
            vec![
                token(
                    "retry-1",
                    "Retry",
                    "retry1@example.com",
                    &synth_secret(b"retry-one"),
                ),
                token(
                    "retry-2",
                    "Retry",
                    "retry2@example.com",
                    &synth_secret(b"retry-two"),
                ),
            ]
        };
        let err = expect_error(
            &writer,
            0,
            Change::Batch {
                tokens: make_tokens(),
                per_token_version: true,
            },
        );
        assert_eq!(err, "save failed");
        assert!(!blocked.join("vault.enc").exists());

        std::fs::rename(&blocked, dir.path.join("batch-blocked-backup"))
            .expect("move blocking file aside");
        std::fs::create_dir_all(&blocked).expect("create parent dir");
        let retried = batch_commit(&writer, 0, make_tokens(), true);
        assert!(retried.schedule_push);
        assert_eq!(retried.snapshot.revision, 1);
        assert_eq!(retried.snapshot.vault.vault_version, 3);
        assert_eq!(
            retried.batch,
            Some(BatchStats {
                added: vec![0, 1],
                duplicates: Vec::new(),
                failed: Vec::new(),
            })
        );
        let loaded = VaultStore::with_path(blocked.join("vault.enc"))
            .load_with_key(&dir.key)
            .expect("load after retry");
        assert!(loaded == *retried.snapshot.vault, "disk vault mismatch");
        assert_eq!(loaded.vault_version, 3);
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn batch_limit_and_empty_input_are_handled() {
        let dir = TempDir::new();
        let (mut writer, _) =
            Writer::start(dir.store(), dir.key, Vault::new()).expect("start writer");

        let empty = batch_commit(&writer, 0, Vec::new(), true);
        assert!(!empty.schedule_push);
        assert_eq!(empty.snapshot.revision, 0);
        assert_eq!(empty.snapshot.vault.vault_version, 1);
        assert_eq!(
            empty.batch,
            Some(BatchStats {
                added: Vec::new(),
                duplicates: Vec::new(),
                failed: Vec::new(),
            })
        );
        assert!(!dir.path.join("vault.enc").exists());

        assert_eq!(
            expect_error(
                &writer,
                1,
                Change::Batch {
                    tokens: Vec::new(),
                    per_token_version: true,
                },
            ),
            "stale"
        );

        let mut oversize = Vec::with_capacity(MAX_BATCH_TOKENS + 1);
        for index in 0..=MAX_BATCH_TOKENS {
            let bytes = (index as u32).to_be_bytes();
            oversize.push(token(
                &format!("bulk-{index}"),
                "Bulk",
                &format!("bulk-{index}@example.com"),
                &synth_secret(&bytes),
            ));
        }
        let err = expect_error(
            &writer,
            0,
            Change::Batch {
                tokens: oversize,
                per_token_version: true,
            },
        );
        assert_eq!(err, "batch too large");
        assert!(!dir.path.join("vault.enc").exists());
        writer.shutdown().expect("shutdown");
    }

    #[test]
    fn queue_full_and_disconnected_are_reported() {
        let (sender, jobs) = sync_channel::<Job>(QUEUE_CAPACITY);
        let writer = Writer {
            sender: Some(sender),
            handle: None,
        };
        for _ in 0..QUEUE_CAPACITY {
            writer.submit(0, Change::Clear).expect("queue slot");
        }
        match writer.submit(0, Change::Clear) {
            Err(message) => assert_eq!(message, "queue full"),
            Ok(_) => panic!("queue should be full"),
        }
        drop(jobs);
        match writer.submit(0, Change::Clear) {
            Err(message) => assert_eq!(message, "writer closed"),
            Ok(_) => panic!("disconnected queue should fail"),
        }
    }
}

//! 04D-3 同步执行器：GPUI 前台上下文与后台执行器适配。
//! 网络、凭据与配置读写一律在后台执行器运行，前台只更新实体状态并发出事件。
//! 纯调度状态集中在 `State`，单元测试只验证状态迁移，不触网也不访问系统凭据。

use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{Context, EventEmitter, Task};
use keyden_core::models::Vault;

use super::sync::{self, Config, Reply};
use super::sync_queue::{Decision, Operation, SyncQueue, Ticket};
use super::vault::Snapshot;

/// 忙时拒绝新操作的固定反馈码
const ERR_BUSY: &str = "busy";
/// 凭据写入成功的固定状态码
const MSG_TOKEN_SAVED: &str = "token_saved";
/// 凭据清除成功的固定状态码
const MSG_TOKEN_CLEARED: &str = "token_cleared";
/// Gist 绑定成功的固定状态码
const MSG_GIST_BOUND: &str = "gist_bound";
/// Gist 解绑成功的固定状态码
const MSG_GIST_UNBOUND: &str = "gist_unbound";
/// 令牌验证成功的固定状态码
const MSG_VALIDATED: &str = "validated";
/// 推送成功的固定状态码
const MSG_PUSHED: &str = "pushed";
/// 拉取落盘确认的固定状态码
const MSG_PULLED: &str = "pulled";
/// 检查远端有更新的固定状态码
const MSG_REMOTE_NEWER: &str = "remote_newer";
/// 检查远端无更新的固定状态码
const MSG_UP_TO_DATE: &str = "up_to_date";
/// 拉取结果已过期、不覆盖本地时的固定状态码
const MSG_RECONFIRM: &str = "reconfirm";
/// 拉取写入失败、解除等待时的固定状态码
const MSG_PULL_FAILED: &str = "pull_failed";
/// 停机后的固定状态码
const MSG_CLOSED: &str = "closed";

/// 设置页只接收固定状态码及会话时间；凭据与请求内容不进入反馈。
pub struct Progress {
    pub busy: bool,
    pub code: String,
    pub last_synced: Option<u64>,
}

/// 同步执行器对外事件；不派生 Debug，避免输出 Vault 内容。
pub enum CloudEvent {
    /// 忙碌状态、配置或最近结果发生变化，需要父层重新读取。
    Status,
    /// 拉取结果已通过校验，交由父层落盘；落盘前保持忙碌。
    Pull { vault: Arc<Vault>, revision: u64 },
}

/// 网络任务完成后的纯逻辑效果，交由适配层执行。
enum Effect {
    None,
    /// 推送新建了 Gist，需要后台绑定该 ID，并记录原始推送修订号。
    Bind {
        id: String,
        generation: u64,
        revision: u64,
    },
    /// 拉取结果需要交给父层落盘。
    Pull {
        vault: Arc<Vault>,
        revision: u64,
    },
}

/// `finish_network` 的纯逻辑结果。
struct Finished {
    decision: Decision,
    effect: Effect,
    busy_changed: bool,
}

/// 同步执行器的纯逻辑状态；不依赖 GPUI，便于单测。
struct State {
    snapshot: Snapshot,
    queue: SyncQueue,
    config: Config,
    auto: bool,
    proxy: String,
    busy: bool,
    message: String,
    activity: &'static str,
    last_synced: Option<u64>,
    awaiting_pull: bool,
    // 初次配置尚未返回时仅记住本地保存时间，绑定得到确认后再安排最新修订。
    initial_save: Option<Instant>,
    credential_busy: bool,
    bind_busy: bool,
    closed: bool,
    generation: u64,
}

impl State {
    /// 构造初始状态：配置尚未异步读回，按未绑定配置队列。
    fn new(snapshot: Snapshot, auto: bool, proxy: String) -> Self {
        let mut queue = SyncQueue::default();
        queue.configure(auto, false);
        Self {
            snapshot,
            queue,
            config: Config::default(),
            auto,
            proxy,
            busy: false,
            message: String::new(),
            activity: "",
            last_synced: None,
            awaiting_pull: false,
            initial_save: None,
            credential_busy: false,
            bind_busy: false,
            closed: false,
            generation: 0,
        }
    }

    /// 解绑或清除令牌后都应撤销待推及重试，保留自动推送偏好。
    fn bound(&self) -> bool {
        self.config.gist_id.is_some() && self.config.token_tail.is_some()
    }

    /// 凭据、绑定与等待落盘的额外忙碌状态。
    fn blocks_extra(&self) -> bool {
        self.awaiting_pull || self.credential_busy || self.bind_busy
    }

    /// 重新计算忙碌状态；返回是否发生变化。
    fn refresh_busy(&mut self) -> bool {
        let next = self.queue.busy() || self.blocks_extra();
        let changed = next != self.busy;
        self.busy = next;
        if !next {
            self.activity = "";
        }
        changed
    }

    fn activity(&self, operation: Operation) -> &'static str {
        match operation {
            Operation::Validate => "validating",
            Operation::Check => "checking",
            Operation::Pull => "pulling",
            Operation::Push if !self.bound() => "creating",
            Operation::Push => "pushing",
            Operation::ForcePush => "force_pushing",
            Operation::AutoPush => "auto_pushing",
        }
    }

    /// 定时器只在本层没有额外忙碌且队列给出延迟时允许排期。
    fn timer_delay(&self, now: Instant) -> Option<Duration> {
        if self.blocks_extra() {
            return None;
        }
        self.queue.delay(now)
    }

    /// 初始配置异步读回：过期或已停机时丢弃；绑定状态变化才重配队列。
    fn apply_config_load(&mut self, generation: u64, result: Result<Config, String>) -> bool {
        if self.closed || generation != self.generation {
            return false;
        }
        let initial_save = self.initial_save.take();
        match result {
            Ok(config) => {
                let was_bound = self.bound();
                self.config = config;
                if was_bound != self.bound() {
                    self.queue.configure(self.auto, self.bound());
                }
                if let Some(saved_at) = initial_save {
                    self.queue.saved(self.snapshot.revision, saved_at);
                }
            }
            Err(code) => {
                self.message = code;
            }
        }
        self.refresh_busy();
        true
    }

    /// 代理或自动同步变化：重配队列使旧请求失效，取消待推。
    fn settings(&mut self, auto: bool, proxy: String) -> bool {
        self.initial_save = None;
        let cancelled_retry = self.message == "retry_pending";
        if cancelled_retry {
            self.message.clear();
        }
        self.auto = auto;
        self.proxy = proxy;
        self.queue.configure(self.auto, self.bound());
        self.refresh_busy() || cancelled_retry
    }

    /// 开始凭据写入；与网络、绑定和等待落盘互斥。
    fn begin_credentials(&mut self) -> Result<u64, &'static str> {
        if self.busy {
            return Err(ERR_BUSY);
        }
        self.credential_busy = true;
        self.message.clear();
        self.refresh_busy();
        Ok(self.generation)
    }

    /// 凭据写入完成：读回配置后才更新，成功后递增代次使更早的配置读回失效。
    fn finish_credentials(
        &mut self,
        generation: u64,
        token: bool,
        empty: bool,
        result: Result<Config, String>,
    ) -> bool {
        self.credential_busy = false;
        let active = !self.closed && generation == self.generation;
        if active {
            match result {
                Ok(config) => {
                    if self.config.gist_id != config.gist_id {
                        self.last_synced = None;
                    }
                    self.config = config;
                    self.message = credential_message(token, empty).to_owned();
                    self.queue.configure(self.auto, self.bound());
                    self.generation = self.generation.wrapping_add(1);
                }
                Err(code) => {
                    self.message = code;
                }
            }
        }
        self.refresh_busy();
        active
    }

    /// 手动操作只通过队列启动；额外忙碌时返回固定 busy 码。
    fn begin_run(&mut self, operation: Operation) -> Result<Ticket, &'static str> {
        if self.blocks_extra() {
            return Err(ERR_BUSY);
        }
        let ticket = self.queue.start(operation, self.snapshot.revision)?;
        self.activity = self.activity(operation);
        self.message.clear();
        self.refresh_busy();
        Ok(ticket)
    }

    /// 网络任务完成必经 `finish`；Ignore 与 Reconfirm 不得产生任何写入效果。
    fn finish_network(&mut self, ticket: Ticket, result: Result<Reply, String>) -> Finished {
        let decision = self.queue.finish(ticket, self.snapshot.revision);
        let mut effect = Effect::None;
        match decision {
            Decision::Ignore => {}
            Decision::Reconfirm => {
                self.message = MSG_RECONFIRM.to_owned();
            }
            Decision::Accept => match result {
                Ok(Reply::BindingChanged(config)) => {
                    // 切换到新绑定，同时撤销上一目标的待推和上次成功时间。
                    self.config = config;
                    self.initial_save = None;
                    self.last_synced = None;
                    self.generation = self.generation.wrapping_add(1);
                    self.queue.configure(self.auto, self.bound());
                    self.message = "binding_changed".to_owned();
                }
                Ok(Reply::Validated) => {
                    self.message = MSG_VALIDATED.to_owned();
                }
                Ok(Reply::Pushed { created }) => match created {
                    Some(id) => {
                        // 绑定期间仍保持忙碌，且绑定结果失效不影响已接受的新建。
                        self.bind_busy = true;
                        self.activity = "binding_created";
                        self.message.clear();
                        effect = Effect::Bind {
                            id,
                            generation: self.generation,
                            revision: ticket.revision,
                        };
                    }
                    None => {
                        self.last_synced = Some(keyden_core::unix_now());
                        self.message = MSG_PUSHED.to_owned();
                    }
                },
                Ok(Reply::Pulled(vault)) => {
                    // 落盘前保持忙碌，等待 saved(false) 或 pull_failed 确认。
                    self.awaiting_pull = true;
                    self.activity = "saving_pull";
                    self.message.clear();
                    effect = Effect::Pull {
                        vault: Arc::new(vault),
                        revision: ticket.revision,
                    };
                }
                Ok(Reply::Checked(newer)) => {
                    self.message = if newer {
                        MSG_REMOTE_NEWER
                    } else {
                        MSG_UP_TO_DATE
                    }
                    .to_owned();
                }
                Err(code) => {
                    // 错误码已由 sync 层固定映射，不含凭据或网络细节。
                    self.message = if matches!(code.as_str(), "network" | "timeout" | "temporary")
                        && self.queue.retry_auto(ticket, Instant::now())
                    {
                        "retry_pending".to_owned()
                    } else {
                        code
                    };
                }
            },
        }
        let busy_changed = self.refresh_busy();
        Finished {
            decision,
            effect,
            busy_changed,
        }
    }

    /// 新建 Gist 后的绑定完成：成功才更新配置并递增代次。
    fn finish_bind(
        &mut self,
        generation: u64,
        revision: u64,
        result: Result<Config, String>,
        now: Instant,
    ) -> bool {
        self.bind_busy = false;
        let active = !self.closed && generation == self.generation;
        if active {
            match result {
                Ok(config) => {
                    self.config = config;
                    self.last_synced = Some(keyden_core::unix_now());
                    self.message = MSG_PUSHED.to_owned();
                    self.queue.configure(self.auto, self.bound());
                    self.generation = self.generation.wrapping_add(1);
                    // 首次创建期间若有更晚本地保存，绑定成功后只按最新修订排一次普通推送。
                    if self.auto && self.snapshot.revision > revision {
                        self.queue.saved(self.snapshot.revision, now);
                    }
                }
                Err(code) => {
                    // 绑定失败不写配置，也不自动重发已新建的 Gist。
                    self.message = code;
                }
            }
        }
        self.refresh_busy();
        active
    }

    /// 本地保存提交防抖；远端保存成功确认拉取并清空待推。
    fn saved(&mut self, snapshot: Snapshot, local: bool, now: Instant) -> bool {
        self.snapshot = snapshot;
        if local {
            if self.auto && !self.bound() && self.generation == 0 && !self.closed {
                self.initial_save = Some(now);
            }
            self.queue.saved(self.snapshot.revision, now);
        } else {
            self.initial_save = None;
            self.queue.pulled(self.snapshot.revision);
            if self.awaiting_pull {
                self.last_synced = Some(keyden_core::unix_now());
            }
            self.awaiting_pull = false;
            self.message = MSG_PULLED.to_owned();
        }
        self.refresh_busy()
    }

    /// 拉取落盘失败：解除等待但不确认拉取，保留原有待推。
    fn pull_failed(&mut self) -> bool {
        if !self.awaiting_pull {
            return false;
        }
        self.awaiting_pull = false;
        self.message = MSG_PULL_FAILED.to_owned();
        self.refresh_busy();
        true
    }

    /// 停机：拒绝新任务、取消待推并递增代次丢弃所有旧结果。
    fn shutdown(&mut self) {
        self.closed = true;
        self.initial_save = None;
        self.generation = self.generation.wrapping_add(1);
        self.queue.shutdown();
        self.awaiting_pull = false;
        self.credential_busy = false;
        self.bind_busy = false;
        self.message = MSG_CLOSED.to_owned();
        self.refresh_busy();
    }
}

/// 凭据写入的成功状态码。
fn credential_message(token: bool, empty: bool) -> &'static str {
    match (token, empty) {
        (true, false) => MSG_TOKEN_SAVED,
        (true, true) => MSG_TOKEN_CLEARED,
        (false, false) => MSG_GIST_BOUND,
        (false, true) => MSG_GIST_UNBOUND,
    }
}

/// 同步执行器实体；仅持有状态与单个可替换定时任务。
pub struct Cloud {
    state: State,
    timer: Option<Task<()>>,
    timer_seq: u64,
}

impl EventEmitter<CloudEvent> for Cloud {}

impl Cloud {
    /// 创建执行器并在后台异步读回脱敏配置，读回后触发 Status。
    pub fn new(snapshot: Snapshot, auto: bool, proxy: String, cx: &mut Context<Self>) -> Self {
        let cloud = Self {
            state: State::new(snapshot, auto, proxy),
            timer: None,
            timer_seq: 0,
        };
        let generation = cloud.state.generation;
        let background = cx.background_executor().spawn(async { sync::config() });
        let task = cx.spawn(async move |this, cx| {
            let result = background.await;
            let _ = this.update(cx, |cloud, cx| {
                cloud.on_config_loaded(generation, result, cx);
            });
        });
        task.detach();
        cloud
    }

    /// 当前脱敏配置的克隆。
    pub fn config(&self) -> Config {
        self.state.config.clone()
    }

    /// 当前是否忙碌（含网络、凭据、绑定与等待拉取落盘）。
    pub fn busy(&self) -> bool {
        self.state.busy
    }

    /// 固定英文状态码，供父层双语翻译。
    pub fn message(&self) -> &str {
        &self.state.message
    }

    pub fn progress(&self, code: &str) -> Progress {
        Progress {
            busy: self.state.busy,
            code: if self.state.busy {
                self.state.activity
            } else {
                code
            }
            .to_owned(),
            last_synced: self.state.last_synced,
        }
    }

    /// 更新自动同步与代理：重配队列使旧请求失效并取消旧计时器。
    pub fn settings(&mut self, auto: bool, proxy: String, cx: &mut Context<Self>) {
        let changed = self.state.settings(auto, proxy);
        self.timer = None;
        self.timer_seq = self.timer_seq.wrapping_add(1);
        if changed {
            cx.emit(CloudEvent::Status);
        }
    }

    /// 后台写入或清除凭据；忙时拒绝并给出固定反馈。
    pub fn credentials(&mut self, token: bool, value: String, cx: &mut Context<Self>) {
        let empty = value.trim().is_empty();
        match self.state.begin_credentials() {
            Ok(generation) => {
                self.state.activity = match (token, empty) {
                    (true, false) => "saving_token",
                    (true, true) => "clearing_token",
                    (false, false) => "binding",
                    (false, true) => "unbinding",
                };
                self.timer = None;
                self.timer_seq = self.timer_seq.wrapping_add(1);
                let background = cx.background_executor().spawn(async move {
                    if token {
                        sync::set_token(&value)
                    } else {
                        sync::bind(&value)
                    }
                });
                let task = cx.spawn(async move |this, cx| {
                    let result = background.await;
                    let _ = this.update(cx, |cloud, cx| {
                        cloud.on_credentials_done(generation, token, empty, result, cx);
                    });
                });
                task.detach();
                cx.emit(CloudEvent::Status);
            }
            Err(code) => {
                self.state.message = code.to_owned();
                cx.emit(CloudEvent::Status);
            }
        }
    }

    /// 本地提交进入防抖；远端成功确认拉取并取消旧计时器。
    pub fn saved(&mut self, snapshot: Snapshot, local: bool, cx: &mut Context<Self>) {
        let busy_changed = self.state.saved(snapshot, local, Instant::now());
        self.arm_timer(cx);
        if busy_changed || !local {
            cx.emit(CloudEvent::Status);
        }
    }

    /// 手动操作只通过 `queue.start` 启动，校验令牌等由后台执行。
    pub fn run(&mut self, op: Operation, validation: Option<String>, cx: &mut Context<Self>) {
        match self.state.begin_run(op) {
            Ok(ticket) => {
                self.start_network(ticket, validation, cx);
            }
            Err(code) => {
                self.state.message = code.to_owned();
                cx.emit(CloudEvent::Status);
            }
        }
    }

    /// 拉取写入失败：解除等待并恢复队列可用性。
    pub fn pull_failed(&mut self, cx: &mut Context<Self>) {
        if self.state.pull_failed() {
            self.arm_timer(cx);
            cx.emit(CloudEvent::Status);
        }
    }

    /// 停机：丢弃定时任务并让所有旧结果失效，不等待后台任务。
    pub fn shutdown(&mut self) {
        self.timer = None;
        self.timer_seq = self.timer_seq.wrapping_add(1);
        self.state.shutdown();
    }

    /// 配置读回完成。
    fn on_config_loaded(
        &mut self,
        generation: u64,
        result: Result<Config, String>,
        cx: &mut Context<Self>,
    ) {
        if self.state.apply_config_load(generation, result) {
            self.arm_timer(cx);
            cx.emit(CloudEvent::Status);
        }
    }

    /// 凭据后台写入完成。
    fn on_credentials_done(
        &mut self,
        generation: u64,
        token: bool,
        empty: bool,
        result: Result<Config, String>,
        cx: &mut Context<Self>,
    ) {
        if self
            .state
            .finish_credentials(generation, token, empty, result)
        {
            self.arm_timer(cx);
            cx.emit(CloudEvent::Status);
        }
    }

    /// 后台网络任务完成：必经 finish，按判定决定是否执行效果。
    fn on_network_done(
        &mut self,
        ticket: Ticket,
        result: Result<Reply, String>,
        cx: &mut Context<Self>,
    ) {
        let Finished {
            decision,
            effect,
            busy_changed,
        } = self.state.finish_network(ticket, result);
        if self.state.closed {
            return;
        }
        let notify = busy_changed || !matches!(decision, Decision::Ignore);
        match effect {
            Effect::None => {
                self.arm_timer(cx);
            }
            Effect::Pull { vault, revision } => {
                self.arm_timer(cx);
                cx.emit(CloudEvent::Pull { vault, revision });
            }
            Effect::Bind {
                id,
                generation,
                revision,
            } => {
                self.start_bind(id, generation, revision, cx);
            }
        }
        if notify {
            cx.emit(CloudEvent::Status);
        }
    }

    /// 后台绑定新建的 Gist ID，期间保持忙碌。
    fn start_bind(&mut self, id: String, generation: u64, revision: u64, cx: &mut Context<Self>) {
        let background = cx
            .background_executor()
            .spawn(async move { sync::bind(&id) });
        let task = cx.spawn(async move |this, cx| {
            let result = background.await;
            let _ = this.update(cx, |cloud, cx| {
                cloud.on_bind_done(generation, revision, result, cx);
            });
        });
        task.detach();
    }

    /// 新建 Gist 绑定完成。
    fn on_bind_done(
        &mut self,
        generation: u64,
        revision: u64,
        result: Result<Config, String>,
        cx: &mut Context<Self>,
    ) {
        if self
            .state
            .finish_bind(generation, revision, result, Instant::now())
        {
            self.arm_timer(cx);
            cx.emit(CloudEvent::Status);
        }
    }

    /// 后台启动一次网络 I/O，完成后回前台交给 finish。
    fn start_network(
        &mut self,
        ticket: Ticket,
        validation: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.timer = None;
        self.timer_seq = self.timer_seq.wrapping_add(1);
        let vault = Arc::clone(&self.state.snapshot.vault);
        let proxy = self.state.proxy.clone();
        let expected_gist = self.state.config.gist_id.clone();
        let background = cx.background_executor().spawn(async move {
            sync::execute(
                ticket.operation,
                vault.as_ref(),
                &proxy,
                expected_gist.as_deref(),
                validation.as_deref(),
            )
        });
        let task = cx.spawn(async move |this, cx| {
            let result = background.await;
            let _ = this.update(cx, |cloud, cx| {
                cloud.on_network_done(ticket, result, cx);
            });
        });
        task.detach();
        cx.emit(CloudEvent::Status);
    }

    /// 按 `queue.delay` 安排单个防抖定时任务，替换前一个任务。
    fn arm_timer(&mut self, cx: &mut Context<Self>) {
        self.timer = None;
        self.timer_seq = self.timer_seq.wrapping_add(1);
        let Some(delay) = self.state.timer_delay(Instant::now()) else {
            return;
        };
        let seq = self.timer_seq;
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |cloud, cx| cloud.on_timer(seq, cx));
        });
        self.timer = Some(task);
    }

    /// 防抖到期：仅通过 `take_due` 启动自动推送。
    fn on_timer(&mut self, seq: u64, cx: &mut Context<Self>) {
        if seq != self.timer_seq {
            return;
        }
        self.timer = None;
        if self.state.blocks_extra() {
            return;
        }
        let Some(ticket) = self.state.queue.take_due(Instant::now()) else {
            // 提前唤醒时按剩余延迟重排一次；零延迟仍无法启动时不轮询。
            if let Some(delay) = self.state.timer_delay(Instant::now()) {
                if !delay.is_zero() {
                    self.arm_timer(cx);
                }
            }
            return;
        };
        self.state.activity = self.state.activity(ticket.operation);
        self.state.refresh_busy();
        self.start_network(ticket, None, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyden_core::models::Vault;

    fn vault(version: i64, updated_at: f64) -> Vault {
        Vault {
            tokens: Vec::new(),
            vault_version: version,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at,
        }
    }

    fn snapshot(value: Vault, revision: u64) -> Snapshot {
        Snapshot {
            vault: Arc::new(value),
            revision,
        }
    }

    fn config(tail: Option<&str>, gist: Option<&str>) -> Config {
        Config {
            token_tail: tail.map(str::to_owned),
            gist_id: gist.map(str::to_owned),
        }
    }

    fn make_state(auto: bool, bound: bool) -> State {
        let mut state = State::new(snapshot(vault(1, 10.0), 0), auto, String::new());
        if bound {
            let generation = state.generation;
            assert!(state.apply_config_load(generation, Ok(config(Some("1234"), Some("abcdef")))));
        }
        state
    }

    #[test]
    fn debounce_uses_queue_delay_and_take_due_returns_auto_push() {
        let mut state = make_state(true, true);
        let base = Instant::now();
        let saved = snapshot(vault(2, 20.0), 1);
        state.saved(saved, true, base);
        assert_eq!(state.timer_delay(base), Some(Duration::from_secs(2)));
        assert_eq!(
            state.timer_delay(base + Duration::from_millis(1999)),
            Some(Duration::from_millis(1))
        );
        assert!(state.begin_run(Operation::AutoPush).is_err());
        assert_eq!(
            state.queue.take_due(base + Duration::from_millis(1999)),
            None
        );
        let ticket = state
            .queue
            .take_due(base + Duration::from_millis(2000))
            .expect("到期应启动自动推送");
        assert_eq!(ticket.operation, Operation::AutoPush);
        assert_eq!(ticket.revision, 1);
        assert!(state.refresh_busy());
        assert!(state.busy);
    }

    #[test]
    fn saved_while_busy_keeps_latest_and_reschedules_after_finish() {
        let mut state = make_state(true, true);
        let base = Instant::now();
        let push = state.begin_run(Operation::Push).expect("手动推送");
        assert!(state.busy);
        assert_eq!(state.timer_delay(base + Duration::from_secs(5)), None);

        state.saved(
            snapshot(vault(3, 30.0), 2),
            true,
            base + Duration::from_millis(500),
        );
        assert_eq!(state.timer_delay(base + Duration::from_secs(5)), None);
        let finished = state.finish_network(push, Ok(Reply::Pushed { created: None }));
        assert_eq!(finished.decision, Decision::Accept);
        assert!(finished.busy_changed);
        assert!(!state.busy);
        assert_eq!(
            state.timer_delay(base + Duration::from_millis(500)),
            Some(Duration::from_secs(2))
        );
        let ticket = state
            .queue
            .take_due(base + Duration::from_millis(2500))
            .expect("完成后应投入待推");
        assert_eq!(ticket.operation, Operation::AutoPush);
        assert_eq!(ticket.revision, 2);
    }

    #[test]
    fn reconfirm_never_overwrites_local_snapshot() {
        let mut state = make_state(false, true);
        let original = snapshot(vault(1, 10.0), 0);
        state.snapshot = original;
        let pull = state.begin_run(Operation::Pull).expect("拉取");
        let local = snapshot(vault(2, 20.0), 2);
        state.saved(local, true, Instant::now());
        let finished = state.finish_network(pull, Ok(Reply::Pulled(vault(9, 90.0))));
        assert_eq!(finished.decision, Decision::Reconfirm);
        assert!(matches!(finished.effect, Effect::None));
        assert_eq!(state.message, MSG_RECONFIRM);
        assert!(!state.awaiting_pull);
        assert!(!state.busy);
        assert_eq!(state.snapshot.revision, 2);
        assert_eq!(state.snapshot.vault.vault_version, 2);
    }

    #[test]
    fn changed_binding_refreshes_config_without_scheduling_or_applying_a_pull() {
        let mut state = make_state(true, true);
        state.last_synced = Some(10);
        let now = Instant::now();
        state.saved(snapshot(vault(2, 20.), 1), true, now);
        assert!(state.timer_delay(now).is_some());
        let pull = state.begin_run(Operation::Pull).unwrap();
        let result = state.finish_network(
            pull,
            Ok(Reply::BindingChanged(config(Some("1234"), Some("a123")))),
        );
        assert!(matches!(result.effect, Effect::None));
        assert_eq!(state.message, "binding_changed");
        assert_eq!(state.config.gist_id.as_deref(), Some("a123"));
        assert_eq!(state.snapshot.revision, 1);
        assert!(state.timer_delay(now).is_none());
        assert!(state.last_synced.is_none());
        assert!(!state.busy && !state.awaiting_pull);
    }

    #[test]
    fn last_success_only_tracks_accepted_pushes_and_saved_pulls() {
        let mut state = make_state(false, true);
        let validation = state.begin_run(Operation::Validate).unwrap();
        assert_eq!(state.activity, "validating");
        state.finish_network(validation, Ok(Reply::Validated));
        let check = state.begin_run(Operation::Check).unwrap();
        state.finish_network(check, Ok(Reply::Checked(false)));
        assert!(state.last_synced.is_none());

        let pull = state.begin_run(Operation::Pull).unwrap();
        state.finish_network(pull, Ok(Reply::Pulled(vault(4, 40.0))));
        assert_eq!(state.activity, "saving_pull");
        assert!(state.last_synced.is_none());
        state.pull_failed();
        assert!(state.last_synced.is_none());

        let push = state.begin_run(Operation::Push).unwrap();
        assert_eq!(state.activity, "pushing");
        state.finish_network(push, Ok(Reply::Pushed { created: None }));
        assert!(state.last_synced.is_some());
        assert!(state.activity.is_empty());
        let generation = state.begin_credentials().unwrap();
        state.finish_credentials(generation, false, true, Ok(config(Some("1234"), None)));
        assert!(state.last_synced.is_none());
    }

    #[test]
    fn accepted_pull_waits_for_saved_false_or_pull_failed() {
        let mut state = make_state(false, true);
        let pull = state.begin_run(Operation::Pull).expect("拉取");
        let remote = vault(7, 70.0);
        let finished = state.finish_network(pull, Ok(Reply::Pulled(remote.clone())));
        assert_eq!(finished.decision, Decision::Accept);
        match finished.effect {
            Effect::Pull { vault, revision } => {
                assert_eq!(*vault, remote);
                assert_eq!(revision, 0);
            }
            _ => panic!("接受拉取应交给父层落盘"),
        }
        assert!(state.awaiting_pull);
        assert!(state.busy);
        assert_eq!(state.begin_run(Operation::Push), Err(ERR_BUSY));
        assert_eq!(state.begin_credentials(), Err(ERR_BUSY));

        // 落盘前快照不变
        assert_eq!(state.snapshot.revision, 0);
        let changed = state.saved(snapshot(remote.clone(), 1), false, Instant::now());
        assert!(changed);
        assert!(!state.awaiting_pull);
        assert!(!state.busy);
        assert_eq!(state.message, MSG_PULLED);
        assert!(state.last_synced.is_some());
        assert_eq!(state.snapshot.revision, 1);
        assert_eq!(state.snapshot.vault.vault_version, 7);
        assert_eq!(state.timer_delay(Instant::now()), None);

        // 写失败解除等待，不确认 pulled
        let pull = state.begin_run(Operation::Pull).expect("再次拉取");
        let _ = state.finish_network(pull, Ok(Reply::Pulled(vault(8, 80.0))));
        assert!(state.awaiting_pull && state.busy);
        assert!(state.pull_failed());
        assert!(!state.awaiting_pull);
        assert!(!state.busy);
        assert_eq!(state.message, MSG_PULL_FAILED);
        assert!(!state.pull_failed());
    }

    #[test]
    fn ignore_from_old_epoch_never_writes_created_id() {
        let mut state = make_state(false, true);
        let push = state.begin_run(Operation::Push).expect("推送");
        let changed = state.settings(false, "http://127.0.0.1:7890".to_owned());
        assert!(!changed);
        assert!(state.busy);
        let finished = state.finish_network(
            push,
            Ok(Reply::Pushed {
                created: Some("abc123".to_owned()),
            }),
        );
        assert_eq!(finished.decision, Decision::Ignore);
        assert!(matches!(finished.effect, Effect::None));
        assert!(finished.busy_changed);
        assert!(!state.busy);
        assert!(!state.bind_busy);
        assert_eq!(state.config.gist_id.as_deref(), Some("abcdef"));
        assert_ne!(state.config.gist_id.as_deref(), Some("abc123"));
        assert_eq!(state.message, "");
        assert_eq!(state.timer_delay(Instant::now()), None);
    }

    #[test]
    fn created_push_binds_in_background_while_busy() {
        let mut state = make_state(true, false);
        let push = state.begin_run(Operation::Push).expect("推送");
        let finished = state.finish_network(
            push,
            Ok(Reply::Pushed {
                created: Some("abc123".to_owned()),
            }),
        );
        assert_eq!(finished.decision, Decision::Accept);
        let (generation, revision) = match finished.effect {
            Effect::Bind {
                id,
                generation,
                revision,
            } => {
                assert_eq!(id, "abc123");
                assert_eq!(revision, 0);
                (generation, revision)
            }
            _ => panic!("新建 Gist 应进入绑定"),
        };
        assert!(state.bind_busy);
        assert!(state.busy);
        assert_eq!(state.begin_run(Operation::Push), Err(ERR_BUSY));
        assert_eq!(state.begin_credentials(), Err(ERR_BUSY));
        let base = Instant::now();
        assert_eq!(state.timer_delay(base), None);

        assert!(state.finish_bind(
            generation,
            revision,
            Ok(config(Some("1234"), Some("abc123"))),
            base
        ));
        assert!(!state.bind_busy);
        assert!(!state.busy);
        assert_eq!(state.message, MSG_PUSHED);
        assert_eq!(state.config.gist_id.as_deref(), Some("abc123"));
        assert_eq!(state.timer_delay(base), None, "无新保存不排期");

        // 绑定成功后已启用绑定，自动推送可按新绑定排期
        state.saved(snapshot(vault(3, 30.0), 1), true, base);
        assert_eq!(state.timer_delay(base), Some(Duration::from_secs(2)));
    }

    #[test]
    fn bind_failure_keeps_config_and_never_retries() {
        let mut state = make_state(false, false);
        let push = state.begin_run(Operation::Push).expect("首次推送");
        let finished = state.finish_network(
            push,
            Ok(Reply::Pushed {
                created: Some("abc123".to_owned()),
            }),
        );
        let (generation, revision) = match finished.effect {
            Effect::Bind {
                generation,
                revision,
                ..
            } => (generation, revision),
            _ => panic!("新建 Gist 应进入绑定"),
        };
        // 绑定失败前即使已有更晚本地保存，也不得排期或重发
        state.saved(snapshot(vault(3, 30.0), revision + 1), true, Instant::now());
        assert!(state.finish_bind(
            generation,
            revision,
            Err("secret_failed".to_owned()),
            Instant::now()
        ));
        assert_eq!(state.message, "secret_failed");
        assert_eq!(state.config.gist_id, None);
        assert!(!state.busy);
        assert_eq!(state.timer_delay(Instant::now()), None);
        assert_eq!(
            state
                .queue
                .take_due(Instant::now() + Duration::from_secs(5)),
            None
        );
    }

    #[test]
    fn bind_success_schedules_only_latest_revision_once() {
        let mut state = make_state(true, false);
        let base = Instant::now();
        state.saved(snapshot(vault(2, 20.0), 1), true, base);
        assert_eq!(state.timer_delay(base), None);
        let push = state.begin_run(Operation::Push).expect("首次推送");
        // 推送 rev1 尚未绑定时又保存 rev2
        state.saved(
            snapshot(vault(3, 30.0), 2),
            true,
            base + Duration::from_millis(500),
        );
        let finished = state.finish_network(
            push,
            Ok(Reply::Pushed {
                created: Some("abc123".to_owned()),
            }),
        );
        assert_eq!(finished.decision, Decision::Accept);
        let (generation, revision) = match finished.effect {
            Effect::Bind {
                generation,
                revision,
                ..
            } => (generation, revision),
            _ => panic!("新建 Gist 应进入绑定"),
        };
        assert_eq!(revision, 1, "绑定效果携带原始推送修订号");
        let done = base + Duration::from_secs(1);
        assert_eq!(state.timer_delay(done), None);
        assert!(state.finish_bind(
            generation,
            revision,
            Ok(config(Some("1234"), Some("abc123"))),
            done
        ));
        assert_eq!(state.message, MSG_PUSHED);
        assert_eq!(state.config.gist_id.as_deref(), Some("abc123"));

        // 只为最新 rev2 按绑定完成时刻两秒排一次普通自动推送（不会新建 Gist）
        assert_eq!(state.timer_delay(done), Some(Duration::from_secs(2)));
        assert_eq!(
            state.timer_delay(done + Duration::from_millis(1999)),
            Some(Duration::from_millis(1))
        );
        assert_eq!(
            state.queue.take_due(done + Duration::from_millis(1999)),
            None
        );
        let ticket = state
            .queue
            .take_due(done + Duration::from_millis(2000))
            .expect("应排期最新修订");
        assert_eq!(ticket.operation, Operation::AutoPush);
        assert_eq!(ticket.revision, 2);
        assert_eq!(
            state
                .finish_network(ticket, Ok(Reply::Pushed { created: None }))
                .decision,
            Decision::Accept
        );
        assert_eq!(state.queue.delay(done + Duration::from_millis(2000)), None);
        assert_eq!(state.queue.take_due(done + Duration::from_secs(5)), None);
    }

    #[test]
    fn config_arriving_after_save_schedules_only_latest_bound_revision() {
        let mut state = make_state(true, false);
        let now = Instant::now();
        state.saved(snapshot(vault(2, 20.), 1), true, now);
        state.saved(
            snapshot(vault(3, 30.), 2),
            true,
            now + Duration::from_secs(1),
        );
        assert!(state.timer_delay(now).is_none());
        assert!(state.apply_config_load(0, Ok(config(Some("1234"), Some("abcdef")))));
        assert_eq!(state.timer_delay(now), Some(Duration::from_secs(3)));
        let ticket = state.queue.take_due(now + Duration::from_secs(3)).unwrap();
        assert_eq!(ticket.revision, 2);
        assert_eq!(ticket.operation, Operation::AutoPush);
    }

    #[test]
    fn transient_auto_push_is_recovered_without_retrying_conflicts() {
        let mut state = make_state(true, true);
        let now = Instant::now();
        state.saved(snapshot(vault(2, 20.0), 1), true, now);
        let ticket = state.queue.take_due(now + Duration::from_secs(2)).unwrap();
        state.finish_network(ticket, Err("timeout".into()));
        assert_eq!(state.message, "retry_pending");
        assert!(state.timer_delay(now).unwrap() >= Duration::from_secs(5));
        let retry = state.queue.take_due(now + Duration::from_secs(10)).unwrap();
        assert_eq!(retry.revision, 1);
        state.finish_network(retry, Err("conflict".into()));
        assert_eq!(state.message, "conflict");
        assert_eq!(state.timer_delay(now), None);
    }

    #[test]
    fn cancelling_retry_clears_pending_notice_and_deadline() {
        let mut state = make_state(true, true);
        let now = Instant::now();
        state.saved(snapshot(vault(2, 20.0), 1), true, now);
        let ticket = state.queue.take_due(now + Duration::from_secs(2)).unwrap();
        state.finish_network(ticket, Err("network".into()));
        assert!(state.settings(false, String::new()));
        assert!(state.message.is_empty());
        assert_eq!(state.timer_delay(now), None);
    }

    #[test]
    fn unknown_push_result_is_not_retried_automatically() {
        let mut state = make_state(true, true);
        let push = state.begin_run(Operation::Push).expect("推送");
        let finished = state.finish_network(push, Err("timeout".to_owned()));
        assert_eq!(finished.decision, Decision::Accept);
        assert!(matches!(finished.effect, Effect::None));
        assert_eq!(state.message, "timeout");
        assert!(!state.busy);
        assert_eq!(state.timer_delay(Instant::now()), None);
        assert_eq!(
            state
                .queue
                .take_due(Instant::now() + Duration::from_secs(10)),
            None
        );
    }

    #[test]
    fn credentials_are_exclusive_with_network_and_refresh_config() {
        let mut state = make_state(true, true);
        let base = Instant::now();
        state.saved(snapshot(vault(2, 20.0), 1), true, base);
        assert!(state.timer_delay(base).is_some());

        let generation = state.begin_credentials().expect("空闲可写凭据");
        assert!(state.credential_busy);
        assert!(state.busy);
        assert_eq!(state.timer_delay(base), None, "凭据期间阻止自动推送");
        assert_eq!(state.begin_run(Operation::Push), Err(ERR_BUSY));
        assert_eq!(state.begin_credentials(), Err(ERR_BUSY));

        let updated = config(Some("9876"), Some("abcdef"));
        assert!(state.finish_credentials(generation, true, false, Ok(updated)));
        assert!(!state.credential_busy);
        assert!(!state.busy);
        assert_eq!(state.message, MSG_TOKEN_SAVED);
        assert_eq!(state.config.token_tail.as_deref(), Some("9876"));
        assert_eq!(state.timer_delay(base), None, "配置变化清空旧待推");

        // 网络忙碌时拒绝凭据写入
        let _push = state.begin_run(Operation::Push).expect("推送");
        assert_eq!(state.begin_credentials(), Err(ERR_BUSY));
        assert!(!state.credential_busy);
    }

    #[test]
    fn clearing_token_disables_automatic_push_even_with_a_saved_gist() {
        let mut state = make_state(true, true);
        let now = Instant::now();
        state.saved(snapshot(vault(2, 20.), 1), true, now);
        assert!(state.timer_delay(now).is_some());
        let generation = state.begin_credentials().unwrap();
        assert!(state.finish_credentials(generation, true, true, Ok(config(None, Some("abcdef")))));
        assert_eq!(state.config.gist_id.as_deref(), Some("abcdef"));
        assert!(!state.bound());
        assert!(state.timer_delay(now).is_none());
        state.saved(snapshot(vault(3, 30.), 2), true, now);
        assert!(state.timer_delay(now).is_none());
    }

    #[test]
    fn credential_messages_cover_token_and_gist_changes() {
        let mut state = make_state(false, false);
        for (token, empty, code) in [
            (true, false, MSG_TOKEN_SAVED),
            (true, true, MSG_TOKEN_CLEARED),
            (false, false, MSG_GIST_BOUND),
            (false, true, MSG_GIST_UNBOUND),
        ] {
            let generation = state.begin_credentials().expect("空闲");
            let updated = if token {
                config(None, None)
            } else {
                config(None, Some("abcdef"))
            };
            assert!(state.finish_credentials(generation, token, empty, Ok(updated)));
            assert_eq!(state.message, code);
        }
    }

    #[test]
    fn stale_credential_and_config_results_are_discarded() {
        let mut state = make_state(false, false);
        let generation = state.begin_credentials().expect("凭据");
        state.shutdown();
        assert!(!state.finish_credentials(
            generation,
            false,
            false,
            Ok(config(Some("9999"), Some("abcdef")))
        ));
        assert_eq!(state.config.gist_id, None);
        assert_eq!(state.config.token_tail, None);
        assert_eq!(state.message, MSG_CLOSED);

        // 凭据成功后更早的配置读回不再覆盖新配置
        let mut state = make_state(false, false);
        let generation = state.begin_credentials().expect("凭据");
        assert!(state.finish_credentials(
            generation,
            false,
            false,
            Ok(config(Some("1234"), Some("abcdef")))
        ));
        assert!(!state.apply_config_load(generation, Ok(config(None, None))));
        assert_eq!(state.config.gist_id.as_deref(), Some("abcdef"));
        assert_eq!(state.config.token_tail.as_deref(), Some("1234"));

        // 凭据失败不递增代次，初始配置仍可读回
        let mut state = make_state(false, false);
        let generation = state.begin_credentials().expect("凭据");
        assert!(state.finish_credentials(generation, true, false, Err("secret_failed".to_owned())));
        assert_eq!(state.message, "secret_failed");
        assert_eq!(state.config.gist_id, None);
        assert!(state.apply_config_load(generation, Ok(config(Some("1234"), Some("abcdef")))));
        assert_eq!(state.config.gist_id.as_deref(), Some("abcdef"));
    }

    #[test]
    fn settings_invalidates_old_requests_and_clears_pending() {
        let mut state = make_state(true, true);
        let base = Instant::now();
        state.saved(snapshot(vault(2, 20.0), 1), true, base);
        let pull = state.begin_run(Operation::Pull).expect("拉取");
        assert!(state.busy);
        let changed = state.settings(false, "http://127.0.0.1:7890".to_owned());
        assert!(!changed);
        assert!(state.busy, "配置失效不释放在途占位");
        assert_eq!(state.timer_delay(base), None);
        let finished = state.finish_network(pull, Ok(Reply::Pulled(vault(9, 90.0))));
        assert_eq!(finished.decision, Decision::Ignore);
        assert!(matches!(finished.effect, Effect::None));
        assert!(!state.awaiting_pull);
        assert!(!state.busy);
        assert_eq!(state.message, "");

        // 关闭自动同步后不再排期
        let mut state = make_state(true, true);
        state.settings(false, String::new());
        state.saved(snapshot(vault(2, 20.0), 1), true, Instant::now());
        assert_eq!(state.timer_delay(Instant::now()), None);
        assert!(
            state.begin_run(Operation::Push).is_ok(),
            "自动关闭不影响手动"
        );
    }

    #[test]
    fn shutdown_cancels_pending_rejects_new_and_ignores_old_results() {
        let mut state = make_state(true, true);
        let base = Instant::now();
        state.saved(snapshot(vault(2, 20.0), 1), true, base);
        assert_eq!(state.timer_delay(base), Some(Duration::from_secs(2)));
        state.shutdown();
        assert_eq!(state.timer_delay(base), None);
        assert_eq!(state.queue.take_due(base + Duration::from_secs(5)), None);
        assert_eq!(state.begin_run(Operation::Push), Err("closed"));
        state.saved(
            snapshot(vault(3, 30.0), 2),
            true,
            base + Duration::from_secs(1),
        );
        assert_eq!(state.timer_delay(base + Duration::from_secs(1)), None);

        // 在途网络完成仍必经 finish，但结果为 Ignore
        let mut state = make_state(false, true);
        let push = state.begin_run(Operation::Push).expect("推送");
        state.shutdown();
        assert!(state.busy, "旧任务仍占位但不阻塞停机返回");
        let finished = state.finish_network(
            push,
            Ok(Reply::Pushed {
                created: Some("abc123".to_owned()),
            }),
        );
        assert_eq!(finished.decision, Decision::Ignore);
        assert!(matches!(finished.effect, Effect::None));
        assert!(!state.busy);
        assert_eq!(state.config.gist_id.as_deref(), Some("abcdef"));
    }

    #[test]
    fn unbound_and_auto_guards_follow_queue_rules() {
        let mut state = make_state(false, false);
        assert_eq!(state.begin_run(Operation::Pull), Err("unbound"));
        assert_eq!(state.begin_run(Operation::AutoPush), Err("auto"));
        assert!(state.begin_run(Operation::Push).is_ok());
        assert_eq!(state.begin_run(Operation::Push), Err("busy"));
    }
}

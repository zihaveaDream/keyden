//! 只读账户快照、过滤投影与验证码展示。

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

use keyden_core::models::{Token, Vault};
use keyden_core::otp;

use super::codes::{CodeMoment, Codes};

const INVALID_INDEX_ERROR: &str = "invalid account index";
/// 小库直接走无缓存路径，避免构建快照索引的固定成本。
const SMALL_VAULT_LIMIT: usize = 8;
/// 置顶账户在分组索引中的哨兵分组号。
const PINNED_GROUP: usize = usize::MAX;
const PINNED_KEY: &str = "__pinned__";
const PINNED_TITLE: &str = "置顶";
const EMPTY_GROUP_TITLE: &str = "·";

/// 账户快照、修订号及其验证码缓存
pub struct Accounts {
    vault: Arc<Vault>,
    by_id: HashMap<String, usize>,
    revision: u64,
    codes: Codes,
    projection: Arc<OnceLock<ProjectionCache>>,
}

/// 热路径只生成随时钟变化的内容，身份文字由面板按快照缓存。
pub struct LiveCode {
    pub code: Option<String>,
    pub remaining: i32,
    pub period: i32,
    pub pinned: bool,
}

/// 供完整展示投影与旧版对照测试使用。
#[cfg(test)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Display {
    pub title: String,
    pub account: String,
    pub code: Option<String>,
    pub remaining: i32,
    pub period: i32,
    pub pinned: bool,
}

/// 列表投影项；Account 持有原数组索引
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Item {
    Header {
        key: String,
        title: String,
        count: usize,
    },
    Account(usize),
}

/// 按分组号压缩存储的成员索引，成员顺序即对应排序模式下的稳定顺序。
struct GroupMembers {
    offsets: Vec<usize>,
    members: Vec<usize>,
}

/// 名称模式下的稳定排序索引，首次使用名称排序时才构建。
struct NameOrder {
    pinned: Vec<usize>,
    normal: Vec<usize>,
    groups: GroupMembers,
}

/// 规范化搜索字段与字符倒排表；首次出现带查询词的投影时才构建。
/// 字段字节存放在连续 arena 中，按 token 与字段范围切片，避免每 token 多次堆分配。
struct SearchIndex {
    arena: String,
    field_ranges: Vec<(usize, usize)>,
    token_offsets: Vec<usize>,
    max_field_len: usize,
    postings: Option<CharPostings>,
}

/// ASCII 字符使用位图倒排（128 字符直接索引），其他 Unicode 字符保留哈希表；
/// 总字符种类受上限约束。
struct CharPostings {
    words: usize,
    ascii_seen: u128,
    ascii_bits: Vec<u64>,
    unicode: HashMap<char, Vec<u32>>,
    distinct: usize,
}

impl CharPostings {
    fn new(token_count: usize) -> Self {
        let words = token_count.div_ceil(64).max(1);
        Self {
            words,
            ascii_seen: 0,
            ascii_bits: vec![0u64; 128 * words],
            unicode: HashMap::new(),
            distinct: 0,
        }
    }

    /// 加入当前 token；字符种类达到上限时返回 false 触发整体回退。
    fn push(&mut self, character: char, token_index: usize, max_chars: usize) -> bool {
        if character.is_ascii() {
            let char_index = character as usize;
            let seen_bit = 1u128 << char_index;
            if self.ascii_seen & seen_bit == 0 {
                if self.distinct >= max_chars {
                    return false;
                }
                self.distinct += 1;
                self.ascii_seen |= seen_bit;
            }
            let word = token_index / 64;
            let bit = 1u64 << (token_index % 64);
            self.ascii_bits[char_index * self.words + word] |= bit;
            true
        } else {
            let token_id = token_index as u32;
            match self.unicode.get_mut(&character) {
                Some(list) => {
                    if list.last() != Some(&token_id) {
                        list.push(token_id);
                    }
                    true
                }
                None => {
                    if self.distinct >= max_chars {
                        return false;
                    }
                    self.distinct += 1;
                    self.unicode.insert(character, vec![token_id]);
                    true
                }
            }
        }
    }

    fn ascii_bits(&self, character: char) -> Option<&[u64]> {
        let char_index = character as usize;
        if self.ascii_seen & (1u128 << char_index) == 0 {
            return None;
        }
        let start = char_index * self.words;
        Some(&self.ascii_bits[start..start + self.words])
    }

    fn unicode_list(&self, character: char) -> Option<&[u32]> {
        self.unicode.get(&character).map(Vec::as_slice)
    }
}

/// 快照级投影索引：随快照发布失效，仅保存派生分组、排序索引与规范化字段。
struct ProjectionCache {
    group_ids: Vec<usize>,
    groups: Vec<String>,
    group_first_title: Vec<String>,
    pinned_manual: Vec<usize>,
    normal_manual: Vec<usize>,
    manual_groups: GroupMembers,
    name: OnceLock<NameOrder>,
    search: OnceLock<Box<SearchIndex>>,
}

impl Accounts {
    fn index(vault: &Vault) -> HashMap<String, usize> {
        let mut by_id = HashMap::with_capacity(vault.tokens.len());
        for (index, token) in vault.tokens.iter().enumerate() {
            by_id.entry(token.id.clone()).or_insert(index);
        }
        by_id
    }

    pub fn index_by_id(&self, id: &str) -> Option<usize> {
        let index = *self.by_id.get(id)?;
        (self.id(index) == Some(id)).then_some(index)
    }

    /// 从共享快照与修订号构造账户视图
    pub fn from_snapshot(vault: Arc<Vault>, revision: u64) -> Self {
        Self {
            by_id: Self::index(&vault),
            vault,
            revision,
            codes: Codes::default(),
            projection: Arc::new(OnceLock::new()),
        }
    }

    /// 当前快照修订号
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// 批量解析、导出和同步共用当前已提交快照。
    pub fn snapshot(&self) -> Arc<Vault> {
        Arc::clone(&self.vault)
    }

    /// 仅接受严格更大的修订号；成功后替换快照并清空验证码与投影索引缓存
    pub fn publish(&mut self, vault: Arc<Vault>, revision: u64) -> bool {
        if revision <= self.revision {
            return false;
        }
        self.by_id = Self::index(&vault);
        self.vault = vault;
        self.revision = revision;
        self.codes.clear();
        self.projection = Arc::new(OnceLock::new());
        true
    }

    /// 大库预热只捕获当前快照的弱引用。先在锁外构建，前台抢先查询时无需等待后台。
    pub(crate) fn search_warmup(&self) -> Option<impl FnOnce() + Send + 'static> {
        if self.vault.tokens.len() < 200
            || self
                .projection
                .get()
                .is_some_and(|cache| cache.search.get().is_some())
        {
            return None;
        }
        let vault = Arc::downgrade(&self.vault);
        let projection = Arc::downgrade(&self.projection);
        Some(move || {
            let (Some(vault), Some(projection)) = (vault.upgrade(), projection.upgrade()) else {
                return;
            };
            if projection.get().is_none() {
                let _ = projection.set(build_projection_cache(&vault));
            }
            let Some(cache) = projection.get() else {
                return;
            };
            if cache.search.get().is_none() && Arc::strong_count(&projection) > 1 {
                let index = build_search_index(&vault);
                let _ = cache.search.set(Box::new(index));
            }
        })
    }

    /// 按原数组索引读取账户 ID
    pub fn id(&self, index: usize) -> Option<&str> {
        self.vault.tokens.get(index).map(|token| token.id.as_str())
    }

    /// 按 ID 返回单条草稿拷贝，不修改快照
    pub fn token(&self, id: &str) -> Option<Token> {
        self.vault.tokens.get(self.index_by_id(id)?).cloned()
    }

    /// 按查询词过滤并投影；Account 索引始终指向原数组
    #[cfg(test)]
    fn project(&self, query: &str, grouped: bool, collapsed: &HashSet<String>) -> Vec<Item> {
        self.project_sorted(query, grouped, collapsed, false)
    }

    /// 按查询词过滤并投影；名称模式在置顶与普通范围各自按名称稳定排序
    pub fn project_sorted(
        &self,
        query: &str,
        grouped: bool,
        collapsed: &HashSet<String>,
        by_name: bool,
    ) -> Vec<Item> {
        let token_count = self.vault.tokens.len();
        if token_count == 0 {
            return Vec::new();
        }
        if token_count <= SMALL_VAULT_LIMIT {
            return self.project_sorted_uncached(query, grouped, collapsed, by_name);
        }
        let cache = self
            .projection
            .get_or_init(|| build_projection_cache(&self.vault));
        self.project_sorted_cached(cache, query, grouped, collapsed, by_name)
    }

    /// 旧版直接扫描算法：同时作为小库快速路径与基准对照基线。
    fn project_sorted_uncached(
        &self,
        query: &str,
        grouped: bool,
        collapsed: &HashSet<String>,
        by_name: bool,
    ) -> Vec<Item> {
        let needle = query.trim().to_lowercase();
        let tokens = &self.vault.tokens;
        let matches = |token: &Token| -> bool {
            if needle.is_empty() {
                return true;
            }
            let title = title_of(token);
            let display_name = token.display_name();
            [
                title.as_str(),
                display_name.as_str(),
                token.issuer.as_str(),
                token.account.as_str(),
                token.label.as_str(),
            ]
            .iter()
            .any(|field| field.trim().to_lowercase().contains(&needle))
        };

        let mut pinned: Vec<usize> = Vec::new();
        let mut groups: BTreeMap<String, (String, Vec<usize>)> = BTreeMap::new();
        let mut flat: Vec<usize> = Vec::new();

        for (index, token) in tokens.iter().enumerate() {
            if !matches(token) {
                continue;
            }
            if token.is_pinned {
                pinned.push(index);
            } else if grouped {
                let key = group_key(token);
                let entry = groups.entry(key).or_insert_with(|| {
                    let title = if token.issuer.trim().is_empty() {
                        "·".to_owned()
                    } else {
                        token.issuer.clone()
                    };
                    (title, Vec::new())
                });
                entry.1.push(index);
            } else {
                flat.push(index);
            }
        }

        let sort_indices = |indices: &mut Vec<usize>| {
            if by_name {
                indices
                    .sort_by(|&left, &right| compare_display_name(&tokens[left], &tokens[right]));
            } else {
                indices.sort_by_key(|&index| tokens[index].sort_order);
            }
        };

        // 置顶与普通范围各自稳定排序，同值保持原数组顺序
        sort_indices(&mut pinned);

        let mut items = Vec::new();
        if !pinned.is_empty() {
            items.push(Item::Header {
                key: "__pinned__".to_owned(),
                title: "置顶".to_owned(),
                count: pinned.len(),
            });
            if !collapsed.contains("__pinned__") {
                items.extend(pinned.into_iter().map(Item::Account));
            }
        }

        if grouped {
            for (key, (title, mut indices)) in groups {
                sort_indices(&mut indices);
                let is_collapsed = collapsed.contains(&key);
                items.push(Item::Header {
                    key,
                    title,
                    count: indices.len(),
                });
                if !is_collapsed {
                    items.extend(indices.into_iter().map(Item::Account));
                }
            }
        } else {
            sort_indices(&mut flat);
            // 平铺稳定排序，不增加普通分组头
            items.extend(flat.into_iter().map(Item::Account));
        }

        items
    }

    /// 使用快照级分组/排序索引与惰性搜索索引完成投影；不缓存查询输入。
    fn project_sorted_cached(
        &self,
        cache: &ProjectionCache,
        query: &str,
        grouped: bool,
        collapsed: &HashSet<String>,
        by_name: bool,
    ) -> Vec<Item> {
        let needle = normalized_query(query);
        let unfiltered = needle.is_empty();
        let tokens = &self.vault.tokens;
        let mut matched: Vec<u8> = if unfiltered {
            Vec::new()
        } else {
            vec![0u8; tokens.len()]
        };
        let mut matched_count = tokens.len();
        if !unfiltered {
            let search = cache
                .search
                .get_or_init(|| Box::new(build_search_index(&self.vault)));
            matched_count = match_search(search, needle.as_ref(), &mut matched);
            if matched_count == 0 {
                return Vec::new();
            }
        }

        let name_order = if by_name {
            Some(
                cache
                    .name
                    .get_or_init(|| build_name_order(tokens, &cache.group_ids, cache.groups.len())),
            )
        } else {
            None
        };
        let (pinned_order, normal_order, group_members) = match name_order {
            Some(order) => (
                order.pinned.as_slice(),
                order.normal.as_slice(),
                &order.groups,
            ),
            None => (
                cache.pinned_manual.as_slice(),
                cache.normal_manual.as_slice(),
                &cache.manual_groups,
            ),
        };

        let mut items = Vec::new();
        if unfiltered {
            items.reserve(matched_count + cache.groups.len() + 1);
        } else {
            items.reserve(matched_count + cache.groups.len().min(matched_count) + 1);
        }
        let pinned_count = if unfiltered {
            pinned_order.len()
        } else {
            pinned_order
                .iter()
                .filter(|&&index| matched[index] != 0)
                .count()
        };
        if pinned_count > 0 {
            items.push(Item::Header {
                key: PINNED_KEY.to_owned(),
                title: PINNED_TITLE.to_owned(),
                count: pinned_count,
            });
            if !collapsed.contains(PINNED_KEY) {
                if unfiltered {
                    items.extend(pinned_order.iter().copied().map(Item::Account));
                } else {
                    items.extend(
                        pinned_order
                            .iter()
                            .copied()
                            .filter(|&index| matched[index] != 0)
                            .map(Item::Account),
                    );
                }
            }
        }

        if grouped {
            for group_index in 0..cache.groups.len() {
                let members = &group_members.members
                    [group_members.offsets[group_index]..group_members.offsets[group_index + 1]];
                let (count, first_index) = if unfiltered {
                    (members.len(), usize::MAX)
                } else {
                    let mut count = 0usize;
                    let mut first_index = usize::MAX;
                    for &index in members {
                        if matched[index] != 0 {
                            count += 1;
                            if index < first_index {
                                first_index = index;
                            }
                        }
                    }
                    (count, first_index)
                };
                if count == 0 {
                    continue;
                }
                let key = &cache.groups[group_index];
                let title = if unfiltered {
                    cache.group_first_title[group_index].clone()
                } else {
                    let issuer = &tokens[first_index].issuer;
                    if issuer.trim().is_empty() {
                        EMPTY_GROUP_TITLE.to_owned()
                    } else {
                        issuer.clone()
                    }
                };
                let is_collapsed = collapsed.contains(key.as_str());
                items.push(Item::Header {
                    key: key.clone(),
                    title,
                    count,
                });
                if !is_collapsed {
                    if unfiltered {
                        items.extend(members.iter().copied().map(Item::Account));
                    } else {
                        items.extend(
                            members
                                .iter()
                                .copied()
                                .filter(|&index| matched[index] != 0)
                                .map(Item::Account),
                        );
                    }
                }
            }
        } else if unfiltered {
            items.extend(normal_order.iter().copied().map(Item::Account));
        } else {
            items.extend(
                normal_order
                    .iter()
                    .copied()
                    .filter(|&index| matched[index] != 0)
                    .map(Item::Account),
            );
        }

        items
    }

    /// 将投影行号映射为拖拽源/目标 ID；返回是否放到目标之后
    pub fn drag_ids(
        &self,
        items: &[Item],
        source: usize,
        target: usize,
        by_name: bool,
    ) -> Option<(String, String, bool)> {
        // 名称排序不参与手动拖拽；同源、越界与标题行一律拒绝
        if by_name || source == target {
            return None;
        }
        let source_index = match items.get(source)? {
            Item::Account(index) => *index,
            Item::Header { .. } => return None,
        };
        let target_index = match items.get(target)? {
            Item::Account(index) => *index,
            Item::Header { .. } => return None,
        };
        let source_token = self.vault.tokens.get(source_index)?;
        let target_token = self.vault.tokens.get(target_index)?;
        // 置顶与普通跨区、同一 ID 均拒绝
        if source_token.is_pinned != target_token.is_pinned || source_token.id == target_token.id {
            return None;
        }
        Some((
            source_token.id.clone(),
            target_token.id.clone(),
            target > source,
        ))
    }

    /// 读取单行展示数据；越界返回 None，验证码按当前修订号缓存
    pub fn live_code(&mut self, index: usize, now: u64) -> Option<LiveCode> {
        let token = self.vault.tokens.get(index)?;
        Some(LiveCode {
            code: self
                .codes
                .code(token, self.revision, now)
                .map(str::to_owned),
            remaining: otp::remaining_seconds(token.period, now),
            period: token.period,
            pinned: token.is_pinned,
        })
    }

    #[cfg(test)]
    fn display(&mut self, index: usize, now: u64) -> Option<Display> {
        let live = self.live_code(index, now)?;
        let token = self.vault.tokens.get(index)?;
        Some(Display {
            title: title_of(token),
            account: token.account.clone(),
            code: live.code,
            remaining: live.remaining,
            period: live.period,
            pinned: live.pinned,
        })
    }

    /// 复制当前验证码；越界直接报错且不调用时钟或写入
    pub fn copy(
        &mut self,
        index: usize,
        clock: impl FnOnce() -> u64,
        write: impl FnOnce(&str) -> Result<(), String>,
    ) -> Result<CodeMoment, String> {
        let Self {
            vault,
            revision,
            codes,
            ..
        } = self;
        let token = vault
            .tokens
            .get(index)
            .ok_or_else(|| INVALID_INDEX_ERROR.to_owned())?;
        codes.copy(token, *revision, clock, write)
    }

    /// 清空全部验证码缓存
    pub fn clear_codes(&mut self) {
        self.codes.clear();
    }

    /// 仅保留可见原数组索引对应账户的缓存
    pub fn retain_codes(&mut self, visible: &HashSet<usize>) {
        self.codes.retain(|id| {
            self.by_id
                .get(id)
                .is_some_and(|index| visible.contains(index))
        });
    }

    /// 快照是否为空
    pub fn is_empty(&self) -> bool {
        self.vault.tokens.is_empty()
    }
}

/// 构建快照级投影索引：仅派生分组与稳定排序索引，不复制密钥或完整 Token。
fn build_projection_cache(vault: &Vault) -> ProjectionCache {
    let tokens = &vault.tokens;
    let mut group_ids = Vec::with_capacity(tokens.len());
    let mut group_map: BTreeMap<String, (usize, String)> = BTreeMap::new();
    for token in tokens {
        let group_id = if token.is_pinned {
            PINNED_GROUP
        } else {
            let key = group_key(token);
            match group_map.get(&key) {
                Some((id, _)) => *id,
                None => {
                    let id = group_map.len();
                    let title = if token.issuer.trim().is_empty() {
                        EMPTY_GROUP_TITLE.to_owned()
                    } else {
                        token.issuer.clone()
                    };
                    group_map.insert(key, (id, title));
                    id
                }
            }
        };
        group_ids.push(group_id);
    }

    let mut groups = Vec::with_capacity(group_map.len());
    let mut group_first_title = Vec::with_capacity(group_map.len());
    let mut remap = vec![0usize; group_map.len()];
    for (key, (original_id, title)) in group_map {
        remap[original_id] = groups.len();
        groups.push(key);
        group_first_title.push(title);
    }
    for group_id in &mut group_ids {
        if *group_id != PINNED_GROUP {
            *group_id = remap[*group_id];
        }
    }

    let mut pinned_manual = Vec::new();
    let mut normal_manual = Vec::new();
    for (index, &group_id) in group_ids.iter().enumerate() {
        if group_id == PINNED_GROUP {
            pinned_manual.push(index);
        } else {
            normal_manual.push(index);
        }
    }
    pinned_manual.sort_by_key(|&index| tokens[index].sort_order);
    normal_manual.sort_by_key(|&index| tokens[index].sort_order);
    let manual_groups = build_group_members(&normal_manual, &group_ids, groups.len());
    ProjectionCache {
        group_ids,
        groups,
        group_first_title,
        pinned_manual,
        normal_manual,
        manual_groups,
        name: OnceLock::new(),
        search: OnceLock::new(),
    }
}

/// 将指定稳定排序的普通索引按分组号压缩为连续成员表。
fn build_group_members(
    normal_order: &[usize],
    group_ids: &[usize],
    group_count: usize,
) -> GroupMembers {
    let mut offsets = vec![0usize; group_count + 1];
    for &index in normal_order {
        offsets[group_ids[index] + 1] += 1;
    }
    for group in 0..group_count {
        offsets[group + 1] += offsets[group];
    }
    let mut cursor = offsets[..group_count].to_vec();
    let mut members = vec![0usize; normal_order.len()];
    for &index in normal_order {
        let group = group_ids[index];
        members[cursor[group]] = index;
        cursor[group] += 1;
    }
    GroupMembers { offsets, members }
}

/// 构建名称排序索引：Windows 复用一次编码的 UTF-16 切片，保持区域排序与同值稳定。
fn build_name_order(tokens: &[Token], group_ids: &[usize], group_count: usize) -> NameOrder {
    let mut pinned: Vec<usize> = Vec::new();
    let mut normal: Vec<usize> = Vec::new();
    let mut display_names: Vec<String> = Vec::with_capacity(tokens.len());
    for (index, token) in tokens.iter().enumerate() {
        display_names.push(token.display_name());
        if token.is_pinned {
            pinned.push(index);
        } else {
            normal.push(index);
        }
    }
    #[cfg(windows)]
    {
        let wide: Vec<Vec<u16>> = display_names
            .iter()
            .map(|name| name.encode_utf16().collect())
            .collect();
        let compare = |left: usize, right: usize| {
            crate::platform::windows::system::compare_wide(&wide[left], &wide[right])
        };
        pinned.sort_by(|&left, &right| compare(left, right));
        normal.sort_by(|&left, &right| compare(left, right));
    }
    #[cfg(not(windows))]
    {
        let lowered: Vec<String> = display_names
            .iter()
            .map(|name| name.to_lowercase())
            .collect();
        pinned.sort_by(|&left, &right| lowered[left].cmp(&lowered[right]));
        normal.sort_by(|&left, &right| lowered[left].cmp(&lowered[right]));
    }
    let groups = build_group_members(&normal, group_ids, group_count);
    NameOrder {
        pinned,
        normal,
        groups,
    }
}

/// 归一化查询词：纯 ASCII 且无大写时零分配借用，其余保持 to_lowercase 语义。
fn normalized_query(query: &str) -> Cow<'_, str> {
    let trimmed = query.trim();
    if trimmed.is_ascii() && !trimmed.bytes().any(|byte| byte.is_ascii_uppercase()) {
        Cow::Borrowed(trimmed)
    } else {
        Cow::Owned(trimmed.to_lowercase())
    }
}

/// 构建规范化搜索字段与字符倒排表；字符种类超限时禁用倒排表并退回线性扫描。
fn build_search_index(vault: &Vault) -> SearchIndex {
    const MAX_INDEXED_CHARS: usize = 4096;
    let tokens = &vault.tokens;
    let mut arena = String::with_capacity(tokens.len().saturating_mul(48));
    let mut field_ranges: Vec<(usize, usize)> = Vec::with_capacity(tokens.len().saturating_mul(3));
    let mut token_offsets: Vec<usize> = Vec::with_capacity(tokens.len() + 1);
    token_offsets.push(0);
    let mut postings = Some(CharPostings::new(tokens.len()));
    let mut max_field_len = 0usize;
    for (token_index, token) in tokens.iter().enumerate() {
        let display_name = token.display_name();
        let title = if token.issuer.trim().is_empty() {
            display_name.replace(['\n', '\r'], "")
        } else {
            token.issuer.replace(['\n', '\r'], "")
        };
        let token_fields_start = field_ranges.len();
        let mut accepted_raw: [&str; 5] = [""; 5];
        let mut accepted_count = 0usize;
        for raw in [
            title.as_str(),
            display_name.as_str(),
            token.issuer.as_str(),
            token.account.as_str(),
            token.label.as_str(),
        ] {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            // 原始 trim 后完全相同则规范化结果必然相同，避免重复小写分配。
            if accepted_raw[..accepted_count]
                .iter()
                .any(|existing| *existing == trimmed)
            {
                continue;
            }
            if accepted_count < accepted_raw.len() {
                accepted_raw[accepted_count] = trimmed;
                accepted_count += 1;
            }
            let start = arena.len();
            if trimmed.is_ascii() {
                for byte in trimmed.bytes() {
                    arena.push(byte.to_ascii_lowercase() as char);
                }
            } else {
                arena.push_str(&trimmed.to_lowercase());
            }
            let end = arena.len();
            let duplicate =
                field_ranges[token_fields_start..]
                    .iter()
                    .any(|&(existing_start, existing_end)| {
                        arena[existing_start..existing_end] == arena[start..end]
                    });
            if duplicate {
                arena.truncate(start);
                continue;
            }
            field_ranges.push((start, end));
            let field_len = end - start;
            max_field_len = max_field_len.max(field_len);
            if let Some(char_postings) = postings.as_mut() {
                let mut exceeded = false;
                for character in arena[start..end].chars() {
                    if !char_postings.push(character, token_index, MAX_INDEXED_CHARS) {
                        exceeded = true;
                        break;
                    }
                }
                if exceeded {
                    postings = None;
                }
            }
        }
        token_offsets.push(field_ranges.len());
    }
    SearchIndex {
        arena,
        field_ranges,
        token_offsets,
        max_field_len,
        postings,
    }
}

/// 判断单个 token 的规范化字段中是否包含查询词；字段均在连续 arena 内切片。
fn token_fields_contain(search: &SearchIndex, token_index: usize, needle: &str) -> bool {
    let start = search.token_offsets[token_index];
    let end = search.token_offsets[token_index + 1];
    search.field_ranges[start..end]
        .iter()
        .any(|&(field_start, field_end)| search.arena[field_start..field_end].contains(needle))
}

/// 在候选倒排表上验证完整子串匹配，返回匹配 token 数；候选表按原数组索引升序。
fn match_search(search: &SearchIndex, needle: &str, matched: &mut [u8]) -> usize {
    // 任一字段都不可能容纳更长的查询词；也避免超长输入进入字符遍历。
    if needle.len() > search.max_field_len {
        return 0;
    }
    if let Some(postings) = &search.postings {
        if needle.is_ascii() {
            for byte in needle.bytes() {
                if postings.ascii_bits(byte as char).is_none() {
                    return 0;
                }
            }
            let single_character = needle.len() == 1;
            let token_count = search.token_offsets.len() - 1;
            let mut count = 0usize;
            for word_index in 0..postings.words {
                let mut word = u64::MAX;
                for byte in needle.bytes() {
                    let bits = postings
                        .ascii_bits(byte as char)
                        .expect("已校验 ASCII 字符存在");
                    word &= bits[word_index];
                }
                while word != 0 {
                    let bit = word.trailing_zeros() as usize;
                    word &= word - 1;
                    let index = word_index * 64 + bit;
                    if index >= token_count {
                        continue;
                    }
                    if single_character || token_fields_contain(search, index, needle) {
                        matched[index] = 1;
                        count += 1;
                    }
                }
            }
            return count;
        }

        let mut best_count = usize::MAX;
        let mut best_character: Option<char> = None;
        let mut character_count = 0usize;
        for character in needle.chars() {
            character_count += 1;
            let count = if character.is_ascii() {
                let bits = match postings.ascii_bits(character) {
                    Some(bits) => bits,
                    None => return 0,
                };
                bits.iter().map(|word| word.count_ones() as usize).sum()
            } else {
                match postings.unicode_list(character) {
                    Some(list) => list.len(),
                    None => return 0,
                }
            };
            if count < best_count {
                best_count = count;
                best_character = Some(character);
            }
        }
        let Some(best_character) = best_character else {
            return 0;
        };
        let single_character = character_count == 1;
        let mut count = 0usize;
        let token_count = search.token_offsets.len() - 1;
        if best_character.is_ascii() {
            let bits = postings
                .ascii_bits(best_character)
                .expect("已校验 ASCII 字符存在");
            for (word_index, &bits_word) in bits.iter().enumerate() {
                let mut word = bits_word;
                while word != 0 {
                    let bit = word.trailing_zeros() as usize;
                    word &= word - 1;
                    let index = word_index * 64 + bit;
                    if index >= token_count {
                        continue;
                    }
                    if single_character || token_fields_contain(search, index, needle) {
                        matched[index] = 1;
                        count += 1;
                    }
                }
            }
        } else {
            let candidates = postings
                .unicode_list(best_character)
                .expect("已校验 Unicode 字符存在");
            for &candidate in candidates {
                let index = candidate as usize;
                if single_character || token_fields_contain(search, index, needle) {
                    matched[index] = 1;
                    count += 1;
                }
            }
        }
        return count;
    }

    let mut count = 0usize;
    for index in 0..search.token_offsets.len() - 1 {
        if token_fields_contain(search, index, needle) {
            matched[index] = 1;
            count += 1;
        }
    }
    count
}

/// Windows 按用户区域设置排序，其他目标使用大小写无关的稳定顺序。
fn compare_display_name(left: &Token, right: &Token) -> Ordering {
    #[cfg(windows)]
    return crate::platform::windows::system::compare(&left.display_name(), &right.display_name());
    #[cfg(not(windows))]
    left.display_name()
        .to_lowercase()
        .cmp(&right.display_name().to_lowercase())
}

/// 展示标题：非空 issuer 优先，否则 display_name，并去除换行
fn title_of(token: &Token) -> String {
    if token.issuer.trim().is_empty() {
        token.display_name().replace(['\n', '\r'], "")
    } else {
        token.issuer.replace(['\n', '\r'], "")
    }
}

/// 分组键：trim 后小写，空白 issuer 归入“·”
fn group_key(token: &Token) -> String {
    let key = token.issuer.trim().to_lowercase();
    if key.is_empty() {
        "·".to_owned()
    } else {
        key
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keyden_core::base32;
    use keyden_core::models::TOTPAlgorithm;
    use std::collections::HashSet;

    const SYNTHETIC_SECRET: &[u8] = b"0123456789abcdef";

    fn token(
        id: &str,
        issuer: &str,
        account: &str,
        label: &str,
        sort_order: i32,
        is_pinned: bool,
    ) -> Token {
        Token {
            id: id.to_owned(),
            issuer: issuer.to_owned(),
            account: account.to_owned(),
            label: label.to_owned(),
            secret: base32::encode(SYNTHETIC_SECRET),
            digits: 6,
            period: 30,
            algorithm: TOTPAlgorithm::Sha1,
            sort_order,
            is_pinned,
            updated_at: 0.0,
        }
    }

    fn vault_with(tokens: Vec<Token>) -> Vault {
        Vault {
            tokens,
            vault_version: 1,
            schema_version: Vault::CURRENT_SCHEMA_VERSION,
            updated_at: 0.0,
        }
    }

    fn make_accounts(tokens: Vec<Token>) -> Accounts {
        Accounts::from_snapshot(Arc::new(vault_with(tokens)), 1)
    }

    fn summary(items: &[Item]) -> Vec<String> {
        items
            .iter()
            .map(|item| match item {
                Item::Header { key, title, count } => format!("H|{key}|{title}|{count}"),
                Item::Account(index) => format!("A|{index}"),
            })
            .collect()
    }

    #[test]
    fn project_filters_fields_and_keeps_original_indices() {
        let accounts = make_accounts(vec![
            token("id-0", "Alpha", "u1", "", 0, false),
            token("id-1", "Beta", "same@example.com", "", 1, false),
            token("id-2", "Alpha", "u3", "特别标签", 2, false),
            token("id-3", "Gamma", "acct", "", 3, false),
            token("id-4", "SpaceIssuer", "空账户", "", 4, false),
            token("id-5", "   ", "empty@example.com", "", 5, false),
            token("id-6", "Delta", "u6", "  同名标签  ", 6, false),
        ]);

        // trim 查询词并大小写不敏感，保留原数组索引
        assert_eq!(
            summary(&accounts.project("  ALPHA  ", true, &HashSet::new())),
            vec!["H|alpha|Alpha|2", "A|0", "A|2"]
        );
        // label / title 命中
        assert_eq!(
            summary(&accounts.project("特别标签", true, &HashSet::new())),
            vec!["H|alpha|Alpha|1", "A|2"]
        );
        // account 命中
        assert_eq!(
            summary(&accounts.project("u1", true, &HashSet::new())),
            vec!["H|alpha|Alpha|1", "A|0"]
        );
        // display_name 命中（带括号的服务商与账户）
        assert_eq!(
            summary(&accounts.project("gamma (acct)", true, &HashSet::new())),
            vec!["H|gamma|Gamma|1", "A|3"]
        );
        assert_eq!(
            summary(&accounts.project("same@example.com", true, &HashSet::new())),
            vec!["H|beta|Beta|1", "A|1"]
        );
        assert_eq!(
            summary(&accounts.project("spaceissuer", true, &HashSet::new())),
            vec!["H|spaceissuer|SpaceIssuer|1", "A|4"]
        );
        // 空 issuer 归入“·”
        assert_eq!(
            summary(&accounts.project("empty@example.com", true, &HashSet::new())),
            vec!["H|·|·|1", "A|5"]
        );
        // 带空白的 label 仍可命中
        assert_eq!(
            summary(&accounts.project("同名标签", true, &HashSet::new())),
            vec!["H|delta|Delta|1", "A|6"]
        );
        // 空白查询不过滤，平铺保留原数组顺序
        assert_eq!(
            summary(&accounts.project("   ", false, &HashSet::new())),
            vec!["A|0", "A|1", "A|2", "A|3", "A|4", "A|5", "A|6"]
        );
        assert!(accounts
            .project("不存在的关键词", true, &HashSet::new())
            .is_empty());

        // 同名账户同时保留，各自指向原数组索引
        let duplicates = make_accounts(vec![
            token("dup-a", "同名服务", "alice@example.com", "", 0, false),
            token("dup-b", "同名服务", "alice@example.com", "", 1, false),
        ]);
        assert_eq!(
            summary(&duplicates.project("同名服务", true, &HashSet::new())),
            vec!["H|同名服务|同名服务|2", "A|0", "A|1"]
        );
    }

    #[test]
    fn project_groups_pinned_collapsed_and_sorts() {
        let accounts = make_accounts(vec![
            token("p-zeta", "Zeta", "pz", "", 5, true),
            token("beta-2", "Beta", "b2", "", 2, false),
            token("p-alpha", "Alpha", "pa", "", 1, true),
            token("beta-0a", "beta", "b0a", "", 0, false),
            token("beta-0b", "BETA ", "b0b", "", 0, false),
            token("empty", "   ", "e", "", 3, false),
        ]);

        // 置顶独立组，组内按 sort_order；普通组按小写 issuer 的 BTreeMap 序，标题保留首个原始 issuer
        assert_eq!(
            summary(&accounts.project("", true, &HashSet::new())),
            vec![
                "H|__pinned__|置顶|2",
                "A|2",
                "A|0",
                "H|beta|Beta|3",
                "A|3",
                "A|4",
                "A|1",
                "H|·|·|1",
                "A|5",
            ]
        );
        // 平铺按 sort_order 稳定排序，不增加普通分组头
        assert_eq!(
            summary(&accounts.project("", false, &HashSet::new())),
            vec![
                "H|__pinned__|置顶|2",
                "A|2",
                "A|0",
                "A|3",
                "A|4",
                "A|1",
                "A|5",
            ]
        );
        // 过滤 beta 后平铺仍按 sort_order 稳定排序
        assert_eq!(
            summary(&accounts.project("beta", false, &HashSet::new())),
            vec!["A|3", "A|4", "A|1"]
        );

        let collapsed: HashSet<String> = ["beta".to_owned(), "__pinned__".to_owned()]
            .into_iter()
            .collect();
        // 折叠保留 Header 与完整计数，省略该组行
        assert_eq!(
            summary(&accounts.project("", true, &collapsed)),
            vec!["H|__pinned__|置顶|2", "H|beta|Beta|3", "H|·|·|1", "A|5",]
        );
        assert_eq!(
            summary(&accounts.project("", false, &collapsed)),
            vec!["H|__pinned__|置顶|2", "A|3", "A|4", "A|1", "A|5",]
        );
    }

    #[test]
    fn display_prefers_issuer_and_uses_core_time_and_code() {
        let source = token(
            "id-display",
            "云端\n服务",
            "用户@example.com",
            "备选",
            0,
            true,
        );
        let fallback = token("id-fallback", "   ", "fallback@example.com", "", 1, false);
        let label_only = token("id-label", "", "a@b.c", "中文\n标签", 2, false);
        let mut accounts = make_accounts(vec![source.clone(), fallback, label_only]);

        let now = 59;
        let first = accounts.display(0, now).expect("合法索引应返回展示数据");
        assert_eq!(first.title, "云端服务");
        assert_eq!(first.account, "用户@example.com");
        assert_eq!(
            first.code,
            keyden_core::otp::generate_code_for(&source, now)
        );
        assert_eq!(first.remaining, 1);
        assert_eq!(
            first.remaining,
            keyden_core::otp::remaining_seconds(source.period, now)
        );
        assert_eq!(first.period, source.period);
        assert!(first.pinned);

        let second = accounts.display(1, now).expect("合法索引应返回展示数据");
        assert_eq!(second.title, "fallback@example.com");
        assert_eq!(second.account, "fallback@example.com");
        assert!(!second.pinned);

        let third = accounts.display(2, now).expect("合法索引应返回展示数据");
        assert_eq!(third.title, "中文标签");
        assert_eq!(third.account, "a@b.c");

        assert!(accounts.display(3, now).is_none());
    }

    #[test]
    fn copy_cross_period_failure_and_invalid_index() {
        let target = token("id-copy", "服务", "acct", "", 0, true);
        let mut accounts = make_accounts(vec![target.clone()]);
        let now59 = 59;
        let now60 = 60;
        let expected59 =
            keyden_core::otp::generate_code_for(&target, now59).expect("合成密钥可生成验证码");
        let expected60 =
            keyden_core::otp::generate_code_for(&target, now60).expect("合成密钥可生成验证码");
        assert_eq!(
            accounts.display(0, now59).unwrap().code.as_deref(),
            Some(expected59.as_str())
        );

        // 59 秒展示后到 60 秒点击：按点击时钟生成新周期验证码
        let mut clock_called = false;
        let mut written: Option<String> = None;
        let result = accounts.copy(
            0,
            || {
                clock_called = true;
                now60
            },
            |code| {
                written = Some(code.to_owned());
                Ok(())
            },
        );
        assert!(result.is_ok());
        assert!(clock_called);
        assert_eq!(written.as_deref(), Some(expected60.as_str()));
        assert_eq!(
            accounts.display(0, now60).unwrap().code.as_deref(),
            Some(expected60.as_str())
        );

        // 写入失败原样透传
        let err = accounts.copy(
            0,
            || now60,
            |_code| Err("clipboard write failed".to_owned()),
        );
        assert_eq!(err, Err("clipboard write failed".to_owned()));

        // 非法索引不调用时钟与写入
        let mut clock_called = false;
        let mut write_called = false;
        let err = accounts.copy(
            1,
            || {
                clock_called = true;
                now60
            },
            |_code| {
                write_called = true;
                Ok(())
            },
        );
        assert!(err.is_err());
        assert!(!clock_called);
        assert!(!write_called);

        // 周期非法时生成失败且不写入
        Arc::make_mut(&mut accounts.vault).tokens[0].period = 0;
        let mut write_called = false;
        let err = accounts.copy(
            0,
            || now60,
            |_code| {
                write_called = true;
                Ok(())
            },
        );
        assert_eq!(err, Err("invalid code".to_owned()));
        assert!(!write_called);
    }

    #[test]
    fn stable_id_index_swaps_with_snapshot_and_rechecks_target() {
        let a = token("a", "A", "one", "", 0, false);
        let b = token("b", "B", "two", "", 1, false);
        let mut accounts = make_accounts(vec![a.clone(), b.clone()]);
        assert_eq!(accounts.index_by_id("a"), Some(0));
        assert_eq!(accounts.index_by_id("b"), Some(1));
        assert!(accounts.publish(
            Arc::new(vault_with(vec![b.clone(), a])),
            accounts.revision() + 1
        ));
        assert_eq!(accounts.index_by_id("a"), Some(1));
        assert!(accounts.publish(Arc::new(vault_with(vec![b])), accounts.revision() + 1));
        assert_eq!(accounts.index_by_id("a"), None);
        assert_eq!(accounts.index_by_id("b"), Some(0));
        accounts.by_id.insert("a".to_owned(), 0);
        assert!(accounts.token("a").is_none());
    }

    #[test]
    fn clear_retain_and_empty_snapshot() {
        let mut accounts = make_accounts(vec![
            token("id-0", "A", "u0", "", 0, false),
            token("id-1", "B", "u1", "", 1, false),
        ]);
        let now = 60;
        let code0 = accounts
            .display(0, now)
            .unwrap()
            .code
            .expect("应生成验证码");
        let code1 = accounts
            .display(1, now)
            .unwrap()
            .code
            .expect("应生成验证码");
        assert_eq!(code0.len(), 6);
        assert_eq!(code1.len(), 6);

        // 修改同 ID token 的位数，用缓存命中与否验证清理范围
        Arc::make_mut(&mut accounts.vault).tokens[0].digits = 8;
        Arc::make_mut(&mut accounts.vault).tokens[1].digits = 8;
        let visible: HashSet<usize> = [0usize, 99usize].into_iter().collect();
        accounts.retain_codes(&visible);

        let kept = accounts.display(0, now).unwrap().code.expect("应保留缓存");
        assert_eq!(kept, code0);
        assert_eq!(kept.len(), 6);

        let evicted = accounts
            .display(1, now)
            .unwrap()
            .code
            .expect("应重新生成验证码");
        assert_eq!(
            evicted,
            keyden_core::otp::generate_code_for(&accounts.vault.tokens[1], now).unwrap()
        );
        assert_eq!(evicted.len(), 8);

        accounts.clear_codes();
        let cleared = accounts
            .display(0, now)
            .unwrap()
            .code
            .expect("应重新生成验证码");
        assert_eq!(
            cleared,
            keyden_core::otp::generate_code_for(&accounts.vault.tokens[0], now).unwrap()
        );
        assert_eq!(cleared.len(), 8);
        assert!(!accounts.is_empty());

        let empty = make_accounts(Vec::new());
        assert!(empty.is_empty());
    }

    #[test]
    fn publish_rejects_old_and_equal_snapshots() {
        let mut accounts = make_accounts(vec![token("id-publish", "服务", "u", "", 0, false)]);
        let now = 60;
        let cached = accounts
            .display(0, now)
            .and_then(|display| display.code)
            .expect("应生成验证码");
        assert_eq!(cached.len(), 6);
        assert_eq!(accounts.revision(), 1);

        // 同 ID 新内容的旧修订与同修订快照均不得替换
        let mut changed = token("id-publish", "服务", "u", "", 0, false);
        changed.digits = 8;
        let stale = Arc::new(vault_with(vec![changed.clone()]));
        assert!(!accounts.publish(stale.clone(), 0));
        assert!(!accounts.publish(stale, 1));
        assert_eq!(accounts.revision(), 1);
        assert_eq!(accounts.token("id-publish").unwrap().digits, 6);

        // 被拒绝的发布不清缓存：同 ID 内容改动后仍命中旧码
        Arc::make_mut(&mut accounts.vault).tokens[0].digits = 8;
        let still_cached = accounts
            .display(0, now)
            .and_then(|display| display.code)
            .expect("旧快照拒绝后缓存应保留");
        assert_eq!(still_cached, cached);

        // 严格更大的修订才替换快照并清空缓存
        assert!(accounts.publish(Arc::new(vault_with(vec![changed])), 2));
        assert_eq!(accounts.revision(), 2);
        let refreshed = accounts
            .display(0, now)
            .and_then(|display| display.code)
            .expect("应重新生成验证码");
        let expected = accounts.token("id-publish").unwrap();
        assert_eq!(
            refreshed,
            keyden_core::otp::generate_code_for(&expected, now).unwrap()
        );
        assert_eq!(refreshed.len(), 8);

        // 新快照生效后再发布更旧修订仍被忽略
        let older = Arc::new(vault_with(vec![token(
            "id-publish",
            "服务",
            "u",
            "",
            0,
            false,
        )]));
        assert!(!accounts.publish(older, 1));
        assert_eq!(accounts.revision(), 2);
        assert_eq!(accounts.token("id-publish").unwrap().digits, 8);
    }

    #[test]
    fn publish_same_id_refreshes_display_and_copy() {
        let now = 90;
        let mut accounts = make_accounts(vec![token("same-id", "服务", "u", "", 0, false)]);
        let old_code = accounts
            .display(0, now)
            .and_then(|display| display.code)
            .expect("应生成验证码");
        assert_eq!(old_code.len(), 6);

        let mut changed = token("same-id", "服务", "u", "", 0, false);
        changed.secret = base32::encode(b"fedcba9876543210");
        changed.digits = 8;
        assert!(accounts.publish(Arc::new(vault_with(vec![changed.clone()])), 2));

        let single = accounts.token("same-id").expect("应按 ID 取单条草稿拷贝");
        assert_eq!(single.digits, 8);
        assert_eq!(single.secret, changed.secret);
        assert_eq!(accounts.id(0), Some("same-id"));
        assert!(accounts.token("missing-id").is_none());
        assert!(accounts.id(1).is_none());
        let mut draft = accounts.token("same-id").unwrap();
        draft.digits = 6;
        assert_eq!(accounts.token("same-id").unwrap().digits, 8);

        let expected = keyden_core::otp::generate_code_for(&changed, now).unwrap();
        let shown = accounts
            .display(0, now)
            .and_then(|display| display.code)
            .expect("应生成验证码");
        assert_eq!(shown, expected);
        assert_eq!(shown.len(), 8);
        assert_ne!(shown, old_code);

        let mut written: Option<String> = None;
        let result = accounts.copy(
            0,
            || now,
            |code| {
                written = Some(code.to_owned());
                Ok(())
            },
        );
        assert!(result.is_ok());
        assert_eq!(written.as_deref(), Some(expected.as_str()));
    }

    #[test]
    fn project_sorted_by_name_keeps_stable_order_per_scope() {
        let accounts = make_accounts(vec![
            token("n-zulu", "P", "u0", "Zulu", 0, true),
            token("n-beta-1", "G1", "u1", "beta", 0, false),
            token("n-alpha", "G1", "u2", "Alpha", 1, false),
            token("n-alpha-pin", "P", "u3", "alpha", 1, true),
            token("n-beta-2", "G1", "u4", "beta", 2, false),
            token("n-charlie", "G1", "u5", "Charlie", 3, false),
            token("n-aardvark", "G2", "u6", "aardvark", 4, false),
            token("n-beta-pin", "P", "u7", "Beta", 2, true),
        ]);
        let uncollapsed = HashSet::new();

        // 手动模式保持 sort_order 顺序与原有分组
        assert_eq!(
            summary(&accounts.project("", true, &uncollapsed)),
            vec![
                "H|__pinned__|置顶|3",
                "A|0",
                "A|3",
                "A|7",
                "H|g1|G1|4",
                "A|1",
                "A|2",
                "A|4",
                "A|5",
                "H|g2|G2|1",
                "A|6",
            ]
        );
        assert_eq!(
            summary(&accounts.project("", false, &uncollapsed)),
            vec![
                "H|__pinned__|置顶|3",
                "A|0",
                "A|3",
                "A|7",
                "A|1",
                "A|2",
                "A|4",
                "A|5",
                "A|6",
            ]
        );
        assert_eq!(
            accounts.project("", true, &uncollapsed),
            accounts.project_sorted("", true, &uncollapsed, false)
        );

        // 名称模式：置顶与普通各自按小写 display_name 稳定排序，同名保留原数组顺序
        assert_eq!(
            summary(&accounts.project_sorted("", true, &uncollapsed, true)),
            vec![
                "H|__pinned__|置顶|3",
                "A|3",
                "A|7",
                "A|0",
                "H|g1|G1|4",
                "A|2",
                "A|1",
                "A|4",
                "A|5",
                "H|g2|G2|1",
                "A|6",
            ]
        );
        assert_eq!(
            summary(&accounts.project_sorted("", false, &uncollapsed, true)),
            vec![
                "H|__pinned__|置顶|3",
                "A|3",
                "A|7",
                "A|0",
                "A|6",
                "A|2",
                "A|1",
                "A|4",
                "A|5",
            ]
        );
    }

    #[test]
    fn drag_ids_maps_filtered_collapsed_rows_and_rejects_headers() {
        let accounts = make_accounts(vec![
            token("pin-alpha", "P", "u0", "Alpha", 2, true),
            token("g1-beta", "G1", "u1", "Beta", 1, false),
            token("pin-aria", "P", "u2", "Aria", 0, true),
            token("g1-able", "G1", "u3", "Able", 2, false),
            token("g2-gamma", "G2", "u4", "Gamma", 1, false),
            token("pin-zulu", "P", "u5", "Zulu", 3, true),
            token("g1-ada", "G1", "u6", "Ada", 0, false),
            token("g2-hidden", "G2", "u7", "Hidden", 0, false),
            token("g3-zebra", "G3", "u8", "Zebra", 0, false),
        ]);
        let collapsed: HashSet<String> = ["g2".to_owned()].into_iter().collect();
        let items = accounts.project("a", true, &collapsed);
        assert_eq!(
            summary(&items),
            vec![
                "H|__pinned__|置顶|2",
                "A|2",
                "A|0",
                "H|g1|G1|3",
                "A|6",
                "A|1",
                "A|3",
                "H|g2|G2|1",
                "H|g3|G3|1",
                "A|8",
            ]
        );

        assert_eq!(
            accounts.drag_ids(&items, 1, 2, false),
            Some(("pin-aria".to_owned(), "pin-alpha".to_owned(), true))
        );
        assert_eq!(
            accounts.drag_ids(&items, 4, 6, false),
            Some(("g1-ada".to_owned(), "g1-able".to_owned(), true))
        );
        assert_eq!(
            accounts.drag_ids(&items, 9, 4, false),
            Some(("g3-zebra".to_owned(), "g1-ada".to_owned(), false))
        );

        // 名称模式、标题行、越界、同源与置顶跨区均拒绝
        assert_eq!(accounts.drag_ids(&items, 4, 6, true), None);
        assert_eq!(accounts.drag_ids(&items, 0, 4, false), None);
        assert_eq!(accounts.drag_ids(&items, 4, 3, false), None);
        assert_eq!(accounts.drag_ids(&items, 4, 7, false), None);
        assert_eq!(accounts.drag_ids(&items, 4, 4, false), None);
        assert_eq!(accounts.drag_ids(&items, items.len(), 4, false), None);
        assert_eq!(accounts.drag_ids(&items, 4, items.len(), false), None);
        assert_eq!(accounts.drag_ids(&items, 1, 4, false), None);
        assert_eq!(accounts.drag_ids(&items, 4, 2, false), None);
    }

    #[test]
    fn drag_ids_rejects_pinned_boundary_and_accepts_within_scope() {
        let accounts = make_accounts(vec![
            token("pin-a", "P", "u0", "Pin A", 0, true),
            token("normal-a", "G", "u1", "Normal A", 1, false),
            token("pin-b", "P", "u2", "Pin B", 2, true),
            token("normal-b", "G", "u3", "Normal B", 3, false),
        ]);
        let items = accounts.project("", false, &HashSet::new());
        assert_eq!(
            summary(&items),
            vec!["H|__pinned__|置顶|2", "A|0", "A|2", "A|1", "A|3",]
        );

        // 置顶内部与普通内部允许拖拽
        assert_eq!(
            accounts.drag_ids(&items, 1, 2, false),
            Some(("pin-a".to_owned(), "pin-b".to_owned(), true))
        );
        assert_eq!(
            accounts.drag_ids(&items, 4, 3, false),
            Some(("normal-b".to_owned(), "normal-a".to_owned(), false))
        );

        // 跨置顶边界两个方向、标题边界与名称模式均拒绝
        assert_eq!(accounts.drag_ids(&items, 2, 3, false), None);
        assert_eq!(accounts.drag_ids(&items, 3, 2, false), None);
        assert_eq!(accounts.drag_ids(&items, 0, 1, false), None);
        assert_eq!(accounts.drag_ids(&items, 1, 0, false), None);
        assert_eq!(accounts.drag_ids(&items, 1, 2, true), None);
        assert_eq!(accounts.drag_ids(&items, 1, 1, false), None);
        assert_eq!(accounts.drag_ids(&items, 1, items.len(), false), None);
        assert_eq!(accounts.drag_ids(&items, items.len(), 1, false), None);
    }

    /// 确定性合成数据生成器：仅用于本地基准与等价测试，不包含真实密钥。
    struct Lcg(u64);

    impl Lcg {
        fn next(&mut self) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            self.0
        }
    }

    const SYNTHETIC_NAMES: &[&str] = &[
        "Alpha",
        "Beta",
        "Gamma",
        "Delta",
        "Acme",
        "Cloud",
        "GitHub",
        "GitLab",
        "Google",
        "Microsoft",
        "腾讯",
        "阿里",
        "华为",
        "百度",
        "Mail",
        "Bank",
        "Shop",
        "VPN",
        "Proj",
        "Team",
    ];

    fn synthetic_group_count(count: usize) -> usize {
        match count {
            0..=24 => 8,
            25..=250 => 37,
            _ => 120,
        }
    }

    fn synthetic_tokens(count: usize) -> Vec<Token> {
        let group_count = synthetic_group_count(count);
        let mut rng = Lcg(0x9E37_79B9_7F4A_7C15 ^ count as u64);
        let mut tokens = Vec::with_capacity(count);
        for index in 0..count {
            let group = (rng.next() >> 16) as usize % group_count;
            let base = if group == 0 {
                "   ".to_owned()
            } else if group < SYNTHETIC_NAMES.len() {
                SYNTHETIC_NAMES[group].to_owned()
            } else if group % 5 == 0 {
                format!("Service{group:03}")
            } else if group % 3 == 0 {
                format!("团队{group:03}")
            } else {
                format!("Group{group:03}")
            };
            let issuer = if group == 0 {
                if index % 2 == 0 {
                    "   ".to_owned()
                } else {
                    "".to_owned()
                }
            } else if index % 4 == 0 {
                format!("{base} ")
            } else if index % 5 == 0 {
                base.to_uppercase()
            } else {
                base
            };
            let account = if index % 7 == 0 {
                format!("用户{index}@example.com")
            } else if index % 3 == 0 {
                format!("user{index}@mail.test")
            } else {
                format!("user{index}+tag{}@example.com", index % 17)
            };
            let label = if index % 9 == 0 {
                format!("备注{index} 混合")
            } else if index % 11 == 0 {
                format!(" 标签{index}\n")
            } else if index % 13 == 0 {
                "   ".to_owned()
            } else if index % 17 == 0 {
                format!("Label {}", index % 23)
            } else {
                String::new()
            };
            let sort_order = (rng.next() % (count as u64 / 2).max(2)) as i32;
            let is_pinned = index % 10 == 0;
            let mut item = token(
                &format!("id-{index}"),
                &issuer,
                &account,
                &label,
                sort_order,
                is_pinned,
            );
            // 仅生成合成占位密钥，禁止使用真实凭据。
            item.digits = if index % 6 == 0 { 8 } else { 6 };
            item.period = if index % 13 == 0 { 60 } else { 30 };
            tokens.push(item);
        }
        tokens
    }

    fn benchmark_queries() -> Vec<&'static str> {
        vec![
            "alpha",
            "BETA",
            "gamma",
            "service0",
            "团队",
            "用户",
            "@example.com",
            "label",
            "备注",
            "mail.test",
            "github",
            "no-such-needle",
            "  ALPHA  ",
        ]
    }

    fn collapsed_for(vault: &Vault) -> HashSet<String> {
        let mut keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for item in &vault.tokens {
            if !item.is_pinned {
                keys.insert(group_key(item));
            }
        }
        let mut collapsed = HashSet::new();
        collapsed.insert("__pinned__".to_owned());
        for (index, key) in keys.into_iter().enumerate() {
            if index % 2 == 0 {
                collapsed.insert(key);
            }
        }
        collapsed
    }

    fn display_baseline(accounts: &mut Accounts, index: usize, now: u64) -> Option<Display> {
        let Accounts {
            vault,
            revision,
            codes,
            ..
        } = accounts;
        let token = vault.tokens.get(index)?;
        let title = title_of(token);
        let code = codes
            .code(token, *revision, now)
            .map(|value| value.to_owned());
        Some(Display {
            title,
            account: token.account.clone(),
            code,
            remaining: otp::remaining_seconds(token.period, now),
            period: token.period,
            pinned: token.is_pinned,
        })
    }

    fn consume_items(items: &[Item]) -> u64 {
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for item in items {
            let mut feed = |value: u64| {
                hash ^= value;
                hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
            };
            match item {
                Item::Header { key, title, count } => {
                    feed(1);
                    for byte in key.bytes().chain(title.bytes()) {
                        feed(byte as u64);
                    }
                    feed(*count as u64);
                }
                Item::Account(index) => {
                    feed(2);
                    feed(*index as u64);
                }
            }
        }
        hash
    }

    fn measure_median_ns(repeat: usize, mut op: impl FnMut() -> usize) -> u128 {
        for _ in 0..3 {
            std::hint::black_box(op());
        }
        let mut samples = Vec::with_capacity(11);
        for _ in 0..11 {
            let start = std::time::Instant::now();
            let mut sink = 0usize;
            for _ in 0..repeat {
                sink = sink.wrapping_add(op());
            }
            std::hint::black_box(sink);
            samples.push(start.elapsed().as_nanos());
        }
        samples.sort_unstable();
        samples[samples.len() / 2]
    }

    /// 计时前先准备并渲染默认列表；只统计准备完成后的输入成本。
    fn measure_post_render_ns(
        repeat: usize,
        mut prepare: impl FnMut() -> (Accounts, Accounts),
        run_baseline: impl Fn(&Accounts) -> usize,
        run_cached: impl Fn(&Accounts) -> usize,
    ) -> (u128, u128) {
        let mut baseline_samples = Vec::with_capacity(11);
        let mut cached_samples = Vec::with_capacity(11);
        for sample in 0..14 {
            let pairs: Vec<(Accounts, Accounts)> = (0..repeat).map(|_| prepare()).collect();
            let start = std::time::Instant::now();
            let mut sink = 0usize;
            for (baseline, _) in &pairs {
                sink = sink.wrapping_add(run_baseline(baseline));
            }
            std::hint::black_box(sink);
            let baseline_elapsed = start.elapsed().as_nanos();
            let start = std::time::Instant::now();
            let mut sink = 0usize;
            for (_, cached) in &pairs {
                sink = sink.wrapping_add(run_cached(cached));
            }
            std::hint::black_box(sink);
            let cached_elapsed = start.elapsed().as_nanos();
            if sample >= 3 {
                baseline_samples.push(baseline_elapsed);
                cached_samples.push(cached_elapsed);
            }
        }
        baseline_samples.sort_unstable();
        cached_samples.sort_unstable();
        (
            baseline_samples[baseline_samples.len() / 2],
            cached_samples[cached_samples.len() / 2],
        )
    }

    fn prepare_default_rendered(
        vault: &Arc<Vault>,
        empty: &HashSet<String>,
    ) -> (Accounts, Accounts) {
        let baseline = Accounts::from_snapshot(Arc::clone(vault), 1);
        let _ = baseline.project_sorted_uncached("", true, empty, false);
        let cached = Accounts::from_snapshot(Arc::clone(vault), 1);
        let _ = cached.project_sorted("", true, empty, false);
        (baseline, cached)
    }

    fn bench_repeat(count: usize) -> usize {
        match count {
            0..=24 => 100,
            25..=250 => 10,
            _ => 2,
        }
    }

    /// 估算快照投影缓存持有的派生缓冲区容量（不含 HashMap 桶开销与原始 Vault）。
    fn projection_cache_bytes(cache: &ProjectionCache) -> usize {
        let strings_bytes = |values: &Vec<String>| -> usize {
            values.capacity() * std::mem::size_of::<String>()
                + values.iter().map(|value| value.capacity()).sum::<usize>()
        };
        let mut bytes = cache.group_ids.capacity() * std::mem::size_of::<usize>()
            + cache.pinned_manual.capacity() * std::mem::size_of::<usize>()
            + cache.normal_manual.capacity() * std::mem::size_of::<usize>()
            + cache.manual_groups.offsets.capacity() * std::mem::size_of::<usize>()
            + cache.manual_groups.members.capacity() * std::mem::size_of::<usize>()
            + strings_bytes(&cache.groups)
            + strings_bytes(&cache.group_first_title);
        if let Some(order) = cache.name.get() {
            bytes += order.pinned.capacity() * std::mem::size_of::<usize>()
                + order.normal.capacity() * std::mem::size_of::<usize>()
                + order.groups.offsets.capacity() * std::mem::size_of::<usize>()
                + order.groups.members.capacity() * std::mem::size_of::<usize>();
        }
        if let Some(search) = cache.search.get() {
            bytes += search.arena.capacity()
                + search.field_ranges.capacity() * std::mem::size_of::<(usize, usize)>()
                + search.token_offsets.capacity() * std::mem::size_of::<usize>();
            if let Some(postings) = &search.postings {
                bytes += postings.ascii_bits.capacity() * std::mem::size_of::<u64>();
                bytes += postings.unicode.len()
                    * (std::mem::size_of::<char>() + std::mem::size_of::<Vec<u32>>());
                bytes += postings
                    .unicode
                    .values()
                    .map(|list| list.capacity() * std::mem::size_of::<u32>())
                    .sum::<usize>();
            }
        }
        bytes
    }

    fn report_scenario_with_unit(
        count: usize,
        scenario: &str,
        repeat: usize,
        divisor: usize,
        baseline_total_ns: u128,
        cached_total_ns: u128,
        unit: &str,
    ) {
        let per_op_divisor = (repeat * divisor) as u128;
        let baseline_ns = baseline_total_ns as f64 / per_op_divisor as f64;
        let cached_ns = cached_total_ns as f64 / per_op_divisor as f64;
        let ratio = if cached_ns > 0.0 {
            baseline_ns / cached_ns
        } else {
            f64::INFINITY
        };
        println!(
            "BENCH n={count:4} scenario={scenario:<28} baseline_ns={baseline_ns:12.1} cached_ns={cached_ns:12.1} ratio={ratio:8.2}x samples=11 warmup=3 repeat={repeat} unit={unit}"
        );
    }

    fn report_scenario(
        count: usize,
        scenario: &str,
        repeat: usize,
        divisor: usize,
        baseline_total_ns: u128,
        cached_total_ns: u128,
    ) {
        report_scenario_with_unit(
            count,
            scenario,
            repeat,
            divisor,
            baseline_total_ns,
            cached_total_ns,
            "ns/op",
        );
    }

    #[test]
    fn cached_projection_matches_legacy_for_synthetic_snapshots() {
        for count in [20usize, 200, 1000] {
            let vault = Arc::new(vault_with(synthetic_tokens(count)));
            let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
            let collapsed = collapsed_for(&vault);
            let empty = HashSet::new();
            let mut queries = benchmark_queries();
            for edge in ["", "   ", "a", "@", "用", "ALPHA", "a-a"] {
                queries.push(edge);
            }
            for query in queries {
                for grouped in [false, true] {
                    for by_name in [false, true] {
                        for use_collapsed in [false, true] {
                            let collapsed_set = if use_collapsed { &collapsed } else { &empty };
                            let expected = summary(&accounts.project_sorted_uncached(
                                query,
                                grouped,
                                collapsed_set,
                                by_name,
                            ));
                            let actual = summary(&accounts.project_sorted(
                                query,
                                grouped,
                                collapsed_set,
                                by_name,
                            ));
                            assert_eq!(
                                actual, expected,
                                "count={count} query={query:?} grouped={grouped} by_name={by_name} collapsed={use_collapsed}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn cached_projection_preserves_first_matched_group_title() {
        let mut tokens = vec![
            token("g-first", "Beta", "one", "", 1, false),
            token("g-match", "BETA ", "needle-account", "", 2, false),
            token("pad-0", "Pad", "p0", "", 0, false),
            token("pad-1", "Pad", "p1", "", 3, false),
            token("pad-2", "Pad", "p2", "", 4, false),
            token("pad-3", "Pad", "p3", "", 5, false),
            token("pad-4", "Pad", "p4", "", 6, false),
            token("pad-5", "Pad", "p5", "", 7, false),
            token("pad-6", "Pad", "p6", "", 8, false),
        ];
        tokens[1].label = "match-label".to_owned();
        let vault = Arc::new(vault_with(tokens));
        let accounts = Accounts::from_snapshot(vault, 1);
        let collapsed = HashSet::new();
        assert_eq!(
            summary(&accounts.project("needle-account", true, &collapsed)),
            vec!["H|beta|BETA |1", "A|1"]
        );
        assert_eq!(
            summary(&accounts.project("match-label", true, &collapsed)),
            vec!["H|beta|BETA |1", "A|1"]
        );
        assert_eq!(
            summary(&accounts.project("", true, &collapsed)),
            vec![
                "H|beta|Beta|2",
                "A|0",
                "A|1",
                "H|pad|Pad|7",
                "A|2",
                "A|3",
                "A|4",
                "A|5",
                "A|6",
                "A|7",
                "A|8",
            ]
        );
    }

    #[test]
    fn small_vault_uses_direct_path_and_cache_is_bounded_to_snapshot() {
        let small = make_accounts(synthetic_tokens(8));
        let items = small.project("", true, &HashSet::new());
        assert!(!items.is_empty());
        assert!(small.projection.get().is_none());

        let large = make_accounts(synthetic_tokens(9));
        let items = large.project("", true, &HashSet::new());
        assert!(!items.is_empty());
        assert!(large.projection.get().is_some());
        // 连续不同查询复用同一个快照索引，不额外缓存查询结果。
        let first_cache = large.projection.get().unwrap() as *const ProjectionCache;
        for query in benchmark_queries() {
            let _ = large.project(query, true, &HashSet::new());
            assert_eq!(
                large.projection.get().unwrap() as *const ProjectionCache,
                first_cache
            );
        }
    }

    #[test]
    fn publish_invalidates_cached_projection_and_display_title() {
        let mut tokens = synthetic_tokens(12);
        tokens[0] = token("id-0", "旧服务", "old@example.com", "", 5, false);
        tokens[1] = token("id-1", "旧服务", "old2@example.com", "", 0, false);
        let mut accounts = Accounts::from_snapshot(Arc::new(vault_with(tokens)), 1);
        let collapsed = HashSet::new();
        let initial = summary(&accounts.project_sorted("", true, &collapsed, false));
        assert!(accounts.projection.get().is_some());
        assert_eq!(accounts.display(0, 90).unwrap().title, "旧服务");
        // 名称排序缓存也先构建一次，验证发布后同步失效。
        let initial_by_name = summary(&accounts.project_sorted("", true, &collapsed, true));
        assert!(initial_by_name.len() > 1);

        // 被拒绝的发布不得替换快照或使缓存失效。
        let rejected = Arc::new(vault_with(vec![
            token("id-0", "新服务", "new@example.com", "", 9, true),
            token("id-1", "新服务", "new2@example.com", "", 9, true),
        ]));
        assert!(!accounts.publish(rejected.clone(), 1));
        assert!(!accounts.publish(rejected, 0));
        assert_eq!(
            summary(&accounts.project_sorted("", true, &collapsed, false)),
            initial
        );
        assert_eq!(accounts.display(0, 90).unwrap().title, "旧服务");

        // 严格更大修订成功发布后，手动/名称索引与展示标题全部按新快照重建。
        let mut replacement = vec![
            token("id-0", "新服务", "new@example.com", "", 9, true),
            token("id-1", "新服务", "new2@example.com", "", 2, false),
        ];
        replacement.extend(synthetic_tokens(10).into_iter().skip(2));
        assert!(accounts.publish(Arc::new(vault_with(replacement)), 2));
        let refreshed = accounts.project_sorted("", true, &collapsed, false);
        assert!(matches!(
            refreshed.first(),
            Some(Item::Header { key, title, count })
                if key == "__pinned__" && title == "置顶" && *count == 1
        ));
        assert_eq!(accounts.display(0, 90).unwrap().title, "新服务");
        assert!(accounts
            .project_sorted("newwarehouse", true, &collapsed, false)
            .is_empty());
        assert_eq!(
            summary(&accounts.project_sorted("新服务", true, &collapsed, true)),
            vec!["H|__pinned__|置顶|1", "A|0", "H|新服务|新服务|1", "A|1"]
        );
        // 旧快照的查询结果不再命中。
        assert_eq!(
            summary(&accounts.project_sorted("旧服务", true, &collapsed, false)),
            Vec::<String>::new()
        );
    }

    #[test]
    fn warmup_never_installs_a_stale_index_or_replaces_a_hot_one() {
        let mut accounts = make_accounts(synthetic_tokens(200));
        let obsolete = accounts.search_warmup().unwrap();
        let next = Arc::new(vault_with(synthetic_tokens(201)));
        assert!(accounts.publish(next, accounts.revision() + 1));
        obsolete();
        assert!(accounts.projection.get().is_none());
        let job = accounts.search_warmup().unwrap();
        std::thread::spawn(job).join().unwrap();
        assert!(accounts.search_warmup().is_none());
        let collapse = HashSet::new();
        for query in benchmark_queries() {
            assert_eq!(
                accounts.project_sorted(query, true, &collapse, false),
                accounts.project_sorted_uncached(query, true, &collapse, false)
            );
        }
        assert!(make_accounts(synthetic_tokens(20))
            .search_warmup()
            .is_none());
    }

    #[test]
    fn search_fallback_beyond_4096_char_kinds_matches_legacy() {
        let mut tokens = Vec::new();
        let mut next_char = 0x4E00u32;
        for token_index in 0..10 {
            let mut label = String::new();
            for _ in 0..420 {
                label.push(char::from_u32(next_char).expect("合成字符有效"));
                next_char += 1;
            }
            tokens.push(token(
                &format!("fallback-{token_index}"),
                &format!("Issuer{token_index}"),
                &format!("acct{token_index}@example.com"),
                &label,
                (token_index % 3) as i32,
                token_index % 5 == 0,
            ));
        }
        let vault = Arc::new(vault_with(tokens));
        let accounts = Accounts::from_snapshot(vault, 1);
        let empty = HashSet::new();
        let first = char::from_u32(0x4E00).unwrap();
        let second = char::from_u32(0x4E01).unwrap();
        let last = char::from_u32(0x4E00 + 4199).unwrap();
        let first_text = first.to_string();
        let pair = format!("{first}{second}");
        let last_text = last.to_string();
        let queries = [
            first_text.as_str(),
            pair.as_str(),
            last_text.as_str(),
            "Issuer3",
            "acct7@example.com",
            "不存在的关键词zz",
            "",
        ];
        for query in queries {
            for grouped in [false, true] {
                for by_name in [false, true] {
                    let expected =
                        summary(&accounts.project_sorted_uncached(query, grouped, &empty, by_name));
                    let actual = summary(&accounts.project_sorted(query, grouped, &empty, by_name));
                    assert_eq!(
                        actual, expected,
                        "超限回退必须与旧投影等价: query={query:?} grouped={grouped} by_name={by_name}"
                    );
                }
            }
        }
        let search = accounts
            .projection
            .get()
            .expect("应构建投影缓存")
            .search
            .get()
            .expect("过滤查询应构建搜索索引");
        assert_eq!(search.token_offsets.len(), 11);
        assert!(!search.field_ranges.is_empty());
        assert!(
            search.postings.is_none(),
            "超过 4096 字符种类必须禁用倒排表"
        );
        assert!(!accounts
            .project_sorted(&first_text, true, &empty, false)
            .is_empty());
    }

    #[test]
    fn publish_invalidates_cached_search_for_different_keywords() {
        let mut tokens = synthetic_tokens(12);
        tokens[0] = token(
            "id-kw",
            "旧服务",
            "old@example.com",
            "legacykeyword",
            0,
            false,
        );
        let mut accounts = Accounts::from_snapshot(Arc::new(vault_with(tokens)), 1);
        let collapsed = HashSet::new();
        assert!(!accounts
            .project_sorted("legacykeyword", true, &collapsed, false)
            .is_empty());
        assert!(!accounts
            .project_sorted("旧服务", true, &collapsed, false)
            .is_empty());
        assert!(!accounts
            .project_sorted("旧", true, &collapsed, false)
            .is_empty());
        assert!(accounts
            .project_sorted("freshkeyword", true, &collapsed, false)
            .is_empty());
        assert!(!accounts
            .project_sorted("legacykeyword", true, &collapsed, true)
            .is_empty());

        let mut replacement = synthetic_tokens(12);
        replacement[0] = token(
            "id-kw",
            "新服务",
            "new@example.com",
            "freshkeyword",
            0,
            false,
        );
        let rejected = Arc::new(vault_with(replacement.clone()));
        assert!(!accounts.publish(rejected, 1));
        assert!(!accounts
            .project_sorted("legacykeyword", true, &collapsed, false)
            .is_empty());
        assert!(accounts
            .project_sorted("freshkeyword", true, &collapsed, false)
            .is_empty());

        let new_vault = Arc::new(vault_with(replacement));
        assert!(accounts.publish(Arc::clone(&new_vault), 2));
        let baseline = Accounts::from_snapshot(new_vault, 2);
        for query in [
            "legacykeyword",
            "old@example.com",
            "旧服务",
            "旧",
            "freshkeyword",
            "new@example.com",
            "新服务",
            "新",
        ] {
            for by_name in [false, true] {
                let expected =
                    summary(&baseline.project_sorted_uncached(query, true, &collapsed, by_name));
                let actual = summary(&accounts.project_sorted(query, true, &collapsed, by_name));
                assert_eq!(
                    actual, expected,
                    "publish 后关键词缓存必须按新快照重建: query={query:?} by_name={by_name}"
                );
            }
        }
        assert!(accounts
            .project_sorted("legacykeyword", true, &collapsed, false)
            .is_empty());
        assert!(!accounts
            .project_sorted("freshkeyword", true, &collapsed, false)
            .is_empty());
    }

    #[test]
    fn long_or_unmatched_query_does_not_grow_snapshot_cache() {
        let vault = Arc::new(vault_with(synthetic_tokens(20)));
        let accounts = Accounts::from_snapshot(vault, 1);
        let empty = HashSet::new();
        assert!(!accounts
            .project_sorted("example.com", true, &empty, false)
            .is_empty());
        let cache = accounts.projection.get().expect("应构建投影缓存");
        let cache_ptr = cache as *const ProjectionCache;
        let search = cache.search.get().expect("过滤查询应构建搜索索引");
        let search_ptr: *const SearchIndex = &**search;
        let fields_before = search.field_ranges.len();
        let distinct_before = search.postings.as_ref().map(|postings| postings.distinct);

        let long_ascii = "a".repeat(100_000);
        assert!(accounts
            .project_sorted(&long_ascii, true, &empty, false)
            .is_empty());
        let long_unicode = "阿".repeat(100_000);
        assert!(accounts
            .project_sorted(&long_unicode, true, &empty, false)
            .is_empty());
        for query in ["é", "Ω", "🚀", "𐐷", "alpha-extra-long-needle"] {
            let _ = accounts.project_sorted(query, true, &empty, false);
        }

        let cache_after = accounts.projection.get().expect("缓存应保持同一快照实例");
        assert_eq!(cache_after as *const ProjectionCache, cache_ptr);
        let search_after = cache_after.search.get().expect("搜索索引应复用");
        assert_eq!(&**search_after as *const SearchIndex, search_ptr);
        assert_eq!(search_after.field_ranges.len(), fields_before);
        assert_eq!(
            search_after
                .postings
                .as_ref()
                .map(|postings| postings.distinct),
            distinct_before
        );
    }

    #[test]
    #[ignore]
    fn benchmark_list_hot_path() {
        use std::hint::black_box;
        // 不启动窗口，也不读取实际账户。分别比较一次 ID 查询、八行取码与一次可见集合裁剪。
        let repeat = 500;
        for count in [20, 200, 1000] {
            let mut accounts = make_accounts(synthetic_tokens(count));
            let vault = accounts.snapshot();
            let last = vault.tokens.last().unwrap().id.as_str();
            let ids: [&str; 3] = [vault.tokens[0].id.as_str(), last, "not-found"];
            let linear = |id: &str| vault.tokens.iter().position(|t| t.id == id);
            for id in ids {
                assert_eq!(linear(id), accounts.index_by_id(id));
            }
            let before = measure_median_ns(repeat, || {
                ids.map(|id| linear(black_box(id)).unwrap_or(0))
                    .iter()
                    .sum()
            });
            let after = measure_median_ns(repeat, || {
                ids.map(|id| accounts.index_by_id(black_box(id)).unwrap_or(0))
                    .iter()
                    .sum()
            });
            let visible: HashSet<_> = (0..8).collect();
            for &i in &visible {
                let old = display_baseline(&mut accounts, i, 90).unwrap();
                let new = accounts.live_code(i, 90).unwrap();
                assert_eq!(
                    (old.code, old.remaining, old.period, old.pinned),
                    (new.code, new.remaining, new.period, new.pinned)
                );
            }
            let rows_before = measure_median_ns(repeat, || {
                visible
                    .iter()
                    .filter(|&&i| black_box(display_baseline(&mut accounts, i, 90)).is_some())
                    .count()
            });
            let rows_after = measure_median_ns(repeat, || {
                visible
                    .iter()
                    .filter(|&&i| black_box(accounts.live_code(i, 90)).is_some())
                    .count()
            });
            let retain_before = measure_median_ns(repeat, || {
                let ids: HashSet<_> = visible
                    .iter()
                    .map(|&i| vault.tokens[i].id.clone())
                    .collect();
                accounts.codes.retain(|id| ids.contains(id));
                ids.len()
            });
            let retain_after = measure_median_ns(repeat, || {
                accounts.retain_codes(&visible);
                visible.len()
            });
            let per_call = [
                before,
                after,
                rows_before,
                rows_after,
                retain_before,
                retain_after,
            ]
            .map(|n| n / repeat as u128);
            println!("LIST_BENCH n={count} ns=[lookup3 old/new, rows8 old/new, retain8 old/new] {per_call:?}");
        }
    }

    #[test]
    #[ignore]
    fn benchmark_projection_baseline_vs_cached() {
        let empty = HashSet::new();
        let now = 90u64;
        for count in [20usize, 200, 1000] {
            let vault = Arc::new(vault_with(synthetic_tokens(count)));
            let collapsed = collapsed_for(&vault);
            let queries = benchmark_queries();
            let repeat = bench_repeat(count);
            println!(
                "BENCH_DATASET n={count} groups={} queries={} repeat={repeat}",
                synthetic_group_count(count),
                queries.len()
            );

            // 1) 首建：每次使用全新 Accounts，包含构建索引/名称排序缓存的成本。
            {
                let expected = {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    consume_items(&accounts.project_sorted_uncached("", true, &empty, false))
                };
                let actual = {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    consume_items(&accounts.project_sorted("", true, &empty, false))
                };
                assert_eq!(actual, expected, "首建结果必须等价");
                let baseline = measure_median_ns(repeat, || {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    let items = accounts.project_sorted_uncached("", true, &empty, false);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                let cached = measure_median_ns(repeat, || {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    let items = accounts.project_sorted("", true, &empty, false);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                report_scenario(count, "first_build_manual", repeat, 1, baseline, cached);
            }
            {
                let expected = {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    consume_items(&accounts.project_sorted_uncached("", true, &empty, true))
                };
                let actual = {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    consume_items(&accounts.project_sorted("", true, &empty, true))
                };
                assert_eq!(actual, expected, "首建名称排序结果必须等价");
                let baseline = measure_median_ns(repeat, || {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    let items = accounts.project_sorted_uncached("", true, &empty, true);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                let cached = measure_median_ns(repeat, || {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    let items = accounts.project_sorted("", true, &empty, true);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                report_scenario(count, "first_build_by_name", repeat, 1, baseline, cached);
            }

            // 首建带查询词：包含惰性构建规范化搜索字段与字符倒排表的成本。
            {
                let query = "alpha";
                let expected = {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    consume_items(&accounts.project_sorted_uncached(query, true, &empty, false))
                };
                let actual = {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    consume_items(&accounts.project_sorted(query, true, &empty, false))
                };
                assert_eq!(actual, expected, "首建过滤查询结果必须等价");
                let baseline = measure_median_ns(repeat, || {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    let items = accounts.project_sorted_uncached(query, true, &empty, false);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                let cached = measure_median_ns(repeat, || {
                    let accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                    let items = accounts.project_sorted(query, true, &empty, false);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                report_scenario(count, "first_filtered_query", repeat, 1, baseline, cached);
            }

            // 2) 连续不同搜索词：分组与平铺模式，热缓存后按查询序列统计。
            for (label, grouped) in [
                ("query_sequence_grouped", true),
                ("query_sequence_flat", false),
            ] {
                let baseline_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let cached_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let _ = cached_accounts.project_sorted("", grouped, &empty, false);
                for query in &queries {
                    let expected = consume_items(
                        &baseline_accounts.project_sorted_uncached(query, grouped, &empty, false),
                    );
                    let actual = consume_items(
                        &cached_accounts.project_sorted(query, grouped, &empty, false),
                    );
                    assert_eq!(actual, expected, "{label} 查询结果必须等价: {query:?}");
                }
                let baseline = measure_median_ns(repeat, || {
                    let mut sink = 0usize;
                    for query in &queries {
                        let items = baseline_accounts
                            .project_sorted_uncached(query, grouped, &empty, false);
                        sink = sink.wrapping_add(items.len());
                        std::hint::black_box(items);
                    }
                    sink
                });
                let cached = measure_median_ns(repeat, || {
                    let mut sink = 0usize;
                    for query in &queries {
                        let items = cached_accounts.project_sorted(query, grouped, &empty, false);
                        sink = sink.wrapping_add(items.len());
                        std::hint::black_box(items);
                    }
                    sink
                });
                report_scenario(count, label, repeat, queries.len(), baseline, cached);
            }

            // 3) 无匹配查询。
            {
                let baseline_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let cached_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let _ = cached_accounts.project_sorted("", true, &empty, false);
                let query = "zzz-no-such-needle-漢";
                assert_eq!(
                    baseline_accounts.project_sorted_uncached(query, true, &empty, false),
                    cached_accounts.project_sorted(query, true, &empty, false)
                );
                let baseline = measure_median_ns(repeat, || {
                    let items =
                        baseline_accounts.project_sorted_uncached(query, true, &empty, false);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                let cached = measure_median_ns(repeat, || {
                    let items = cached_accounts.project_sorted(query, true, &empty, false);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                report_scenario(count, "no_match_grouped", repeat, 1, baseline, cached);
            }

            // 4) 按名排序（预热后复用快照级名称顺序；首建成本见 first_build_by_name）。
            {
                let baseline_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let cached_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let _ = cached_accounts.project_sorted("", true, &empty, true);
                for query in &queries {
                    let expected = consume_items(
                        &baseline_accounts.project_sorted_uncached(query, true, &empty, true),
                    );
                    let actual =
                        consume_items(&cached_accounts.project_sorted(query, true, &empty, true));
                    assert_eq!(actual, expected, "按名排序结果必须等价: {query:?}");
                }
                let baseline = measure_median_ns(repeat, || {
                    let mut sink = 0usize;
                    for query in &queries {
                        let items =
                            baseline_accounts.project_sorted_uncached(query, true, &empty, true);
                        sink = sink.wrapping_add(items.len());
                        std::hint::black_box(items);
                    }
                    sink
                });
                let cached = measure_median_ns(repeat, || {
                    let mut sink = 0usize;
                    for query in &queries {
                        let items = cached_accounts.project_sorted(query, true, &empty, true);
                        sink = sink.wrapping_add(items.len());
                        std::hint::black_box(items);
                    }
                    sink
                });
                report_scenario(
                    count,
                    "by_name_sequence",
                    repeat,
                    queries.len(),
                    baseline,
                    cached,
                );
            }

            // 5) 分组 + 折叠（空查询，重复展示同一快照视图）。
            {
                let baseline_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let cached_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let _ = cached_accounts.project_sorted("", true, &collapsed, false);
                assert_eq!(
                    consume_items(
                        &baseline_accounts.project_sorted_uncached("", true, &collapsed, false,)
                    ),
                    consume_items(&cached_accounts.project_sorted("", true, &collapsed, false))
                );
                let baseline = measure_median_ns(repeat, || {
                    let items =
                        baseline_accounts.project_sorted_uncached("", true, &collapsed, false);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                let cached = measure_median_ns(repeat, || {
                    let items = cached_accounts.project_sorted("", true, &collapsed, false);
                    let len = items.len();
                    std::hint::black_box(items);
                    len
                });
                report_scenario(count, "grouped_collapsed", repeat, 1, baseline, cached);
            }

            // 6) 重复显示：逐行读取展示数据（标题/账户/已验证码缓存）。
            {
                let mut baseline_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let mut cached_accounts = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let _ = baseline_accounts.project_sorted("", true, &empty, false);
                let _ = cached_accounts.project_sorted("", true, &empty, false);
                for index in 0..count {
                    assert_eq!(
                        display_baseline(&mut baseline_accounts, index, now),
                        cached_accounts.display(index, now)
                    );
                }
                let display_repeat = match count {
                    0..=24 => 1000,
                    25..=250 => 200,
                    _ => 100,
                };
                let baseline = measure_median_ns(display_repeat, || {
                    let mut sink = 0usize;
                    for index in 0..count {
                        // 展示路径未改动：旧实现与当前实现一致，两侧均走真实 display。
                        let display = baseline_accounts
                            .display(index, now)
                            .expect("合成索引应可展示");
                        sink = sink
                            .wrapping_add(display.title.len())
                            .wrapping_add(display.account.len())
                            .wrapping_add(display.code.map_or(0, |code| code.len()));
                    }
                    sink
                });
                let cached = measure_median_ns(display_repeat, || {
                    let mut sink = 0usize;
                    for index in 0..count {
                        let display = cached_accounts
                            .display(index, now)
                            .expect("合成索引应可展示");
                        sink = sink
                            .wrapping_add(display.title.len())
                            .wrapping_add(display.account.len())
                            .wrapping_add(display.code.map_or(0, |code| code.len()));
                    }
                    sink
                });
                report_scenario(
                    count,
                    "repeated_display_rows",
                    display_repeat,
                    count,
                    baseline,
                    cached,
                );
            }

            // 8) 已渲染默认列表后的冷到热成本：默认列表渲染在计时外，输入包含首次搜索索引构建。
            {
                let typed_prefixes = ["e", "ex", "exa", "exam", "example"];
                let (baseline_accounts, cached_accounts) = prepare_default_rendered(&vault, &empty);
                assert_eq!(
                    consume_items(
                        &baseline_accounts.project_sorted_uncached("a", true, &empty, false,)
                    ),
                    consume_items(&cached_accounts.project_sorted("a", true, &empty, false))
                );
                let (baseline_accounts, cached_accounts) = prepare_default_rendered(&vault, &empty);
                for prefix in typed_prefixes {
                    assert_eq!(
                        consume_items(
                            &baseline_accounts
                                .project_sorted_uncached(prefix, true, &empty, false,)
                        ),
                        consume_items(
                            &cached_accounts.project_sorted(prefix, true, &empty, false,)
                        ),
                        "逐字输入必须与旧投影等价: {prefix:?}"
                    );
                }

                let (baseline, cached) = measure_post_render_ns(
                    repeat,
                    || prepare_default_rendered(&vault, &empty),
                    |accounts| {
                        let items = accounts.project_sorted_uncached("a", true, &empty, false);
                        let len = items.len();
                        std::hint::black_box(items);
                        len
                    },
                    |accounts| {
                        let items = accounts.project_sorted("a", true, &empty, false);
                        let len = items.len();
                        std::hint::black_box(items);
                        len
                    },
                );
                report_scenario(
                    count,
                    "rendered_first_single_char",
                    repeat,
                    1,
                    baseline,
                    cached,
                );

                let (baseline, cached) = measure_post_render_ns(
                    repeat,
                    || prepare_default_rendered(&vault, &empty),
                    |accounts| {
                        let mut sink = 0usize;
                        for prefix in typed_prefixes {
                            let items =
                                accounts.project_sorted_uncached(prefix, true, &empty, false);
                            sink = sink.wrapping_add(items.len());
                            std::hint::black_box(items);
                        }
                        sink
                    },
                    |accounts| {
                        let mut sink = 0usize;
                        for prefix in typed_prefixes {
                            let items = accounts.project_sorted(prefix, true, &empty, false);
                            sink = sink.wrapping_add(items.len());
                            std::hint::black_box(items);
                        }
                        sink
                    },
                );
                report_scenario_with_unit(
                    count,
                    "typed_prefix_cold_to_hot_total",
                    repeat,
                    1,
                    baseline,
                    cached,
                    "ns/full-sequence",
                );
            }

            // 7) 缓存内存代价：手动投影 + 名称排序 + 过滤查询全部预热后的派生缓冲区。
            {
                let warm = Accounts::from_snapshot(Arc::clone(&vault), 1);
                let _ = warm.project_sorted("", true, &empty, false);
                let _ = warm.project_sorted("", true, &empty, true);
                let _ = warm.project_sorted("alpha", true, &empty, false);
                let bytes =
                    projection_cache_bytes(warm.projection.get().expect("应已构建投影缓存"));
                println!(
                    "BENCH_CACHE_MEMORY n={count:4} derived_capacity_bytes={bytes:8} bytes_per_account={:.1}",
                    bytes as f64 / count as f64
                );
            }
        }
    }
}

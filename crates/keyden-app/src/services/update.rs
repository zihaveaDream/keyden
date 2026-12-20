//! 更新检查服务：查询 GitHub Releases 最新版本并校验其发布页地址。
//!
//! - `check` 只发起一次 GitHub API 请求，不打开浏览器、不写任何文件。
//! - 失败统一返回固定短码，不记录代理地址、URL 或响应内容。
//! - 测试与 `migration-fixture` 构建下 `check` 直接返回 `offline`，绝不联网。

use semver::Version;

/// 发布仓库主页，来自 Cargo.toml 的 repository 字段。
pub const HOME: &str = env!("CARGO_PKG_REPOSITORY");

const TAG_PREFIX: &str = "/releases/tag/";
/// `check` 在隔离/测试构建下的固定错误码。
#[cfg(any(test, feature = "migration-fixture"))]
const ERR_OFFLINE: &str = "offline";

#[cfg(any(test, not(feature = "migration-fixture")))]
use std::io::Read;

#[cfg(any(test, not(feature = "migration-fixture")))]
const GITHUB_PREFIX: &str = "https://github.com/";
#[cfg(any(test, not(feature = "migration-fixture")))]
const API_PREFIX: &str = "https://api.github.com/repos/";
#[cfg(any(test, not(feature = "migration-fixture")))]
const API_SUFFIX: &str = "/releases/latest";
#[cfg(any(test, not(feature = "migration-fixture")))]
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
/// 连接超时与整体请求超时：15 秒。
#[cfg(any(test, not(feature = "migration-fixture")))]
const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// 响应体上限：1 MiB。
#[cfg(any(test, not(feature = "migration-fixture")))]
const MAX_BODY_BYTES: u64 = 1024 * 1024;

/// 固定错误短码（不含任何外部输入）。
#[cfg(any(test, not(feature = "migration-fixture")))]
const ERR_HOME_INVALID: &str = "home_invalid";
#[cfg(any(test, not(feature = "migration-fixture")))]
const ERR_PROXY_INVALID: &str = "proxy_invalid";
#[cfg(any(test, not(feature = "migration-fixture")))]
const ERR_REQUEST_FAILED: &str = "request_failed";
#[cfg(any(test, not(feature = "migration-fixture")))]
const ERR_RESPONSE_TOO_LARGE: &str = "response_too_large";
#[cfg(any(test, not(feature = "migration-fixture")))]
const ERR_RESPONSE_INVALID: &str = "response_invalid";
#[cfg(any(test, not(feature = "migration-fixture")))]
const ERR_URL_NOT_ALLOWED: &str = "url_not_allowed";
#[cfg(any(test, not(feature = "migration-fixture")))]
const ERR_TAG_MISMATCH: &str = "tag_mismatch";
#[cfg(any(test, not(feature = "migration-fixture")))]
const ERR_VERSION_INVALID: &str = "version_invalid";

/// 最新发布版本信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    /// 去掉可选 `v` 前缀后的语义版本。
    pub version: String,
    /// 校验通过的发布页地址（保留原始标签形态）。
    pub url: String,
    /// 是否比当前应用版本更新。
    pub newer: bool,
}

/// 检查最新发布版本；`proxy` 为空表示直连，非空时必须是合法代理地址。
pub fn check(proxy: &str) -> Result<Release, String> {
    #[cfg(any(test, feature = "migration-fixture"))]
    {
        let _ = proxy;
        Err(ERR_OFFLINE.to_owned())
    }
    #[cfg(not(any(test, feature = "migration-fixture")))]
    {
        check_online(proxy)
    }
}

/// 仅允许 HOME 本身及其精确的 `/releases/tag/<合法语义版本或 v 版本>`。
pub fn allowed(url: &str) -> bool {
    if url.is_empty() || url.chars().any(is_forbidden_url_char) {
        return false;
    }
    if url == HOME {
        return true;
    }
    let Some(rest) = url.strip_prefix(HOME) else {
        return false;
    };
    let Some(tag) = rest.strip_prefix(TAG_PREFIX) else {
        return false;
    };
    parse_tag(tag).is_some()
}

/// 查询串、空格、反斜杠、百分号、片段与控制字符一律拒绝。
fn is_forbidden_url_char(c: char) -> bool {
    matches!(c, ' ' | '\\' | '%' | '?' | '#' | '\t' | '\n' | '\r') || c.is_control()
}

/// 解析标签中的语义版本：允许一个可选的小写 `v` 前缀。
fn parse_tag(tag: &str) -> Option<Version> {
    let core = tag.strip_prefix('v').unwrap_or(tag);
    Version::parse(core).ok()
}

#[cfg(not(any(test, feature = "migration-fixture")))]
fn check_online(proxy: &str) -> Result<Release, String> {
    let agent = build_agent(proxy)?;
    let response = agent
        .get(&releases_url()?)
        .set("Accept", "application/vnd.github+json")
        .call()
        .map_err(|_| ERR_REQUEST_FAILED.to_owned())?;
    // 已禁用重定向（含跨域），3xx 会原样返回，这里只接受 2xx。
    if !(200..300).contains(&response.status()) {
        return Err(ERR_REQUEST_FAILED.to_owned());
    }
    let body = read_body(response.into_reader())?;
    parse_release(&body, &current_version()?)
}

/// 构建 Agent：15 秒超时、固定 UA、禁止重定向、空代理直连。
#[cfg(any(test, not(feature = "migration-fixture")))]
fn build_agent(proxy: &str) -> Result<ureq::Agent, String> {
    let mut builder = ureq::AgentBuilder::new()
        .user_agent(concat!("keyden/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(TIMEOUT)
        .timeout(TIMEOUT)
        .redirects(0)
        .try_proxy_from_env(false);
    let proxy = proxy.trim();
    if !proxy.is_empty() {
        let parsed = ureq::Proxy::new(proxy).map_err(|_| ERR_PROXY_INVALID.to_owned())?;
        builder = builder.proxy(parsed);
    }
    Ok(builder.build())
}

/// 由 HOME 去掉 `https://github.com/` 得到 owner/repo，拼出最新发布 API。
#[cfg(any(test, not(feature = "migration-fixture")))]
fn releases_url() -> Result<String, String> {
    let slug = HOME
        .strip_prefix(GITHUB_PREFIX)
        .ok_or_else(|| ERR_HOME_INVALID.to_owned())?;
    let mut parts = slug.split('/');
    let owner = parts.next().unwrap_or_default();
    let repo = parts.next().unwrap_or_default();
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    if parts.next().is_some() || !valid(owner) || !valid(repo) {
        return Err(ERR_HOME_INVALID.to_owned());
    }
    Ok(format!("{API_PREFIX}{owner}/{repo}{API_SUFFIX}"))
}

#[cfg(any(test, not(feature = "migration-fixture")))]
fn current_version() -> Result<Version, String> {
    Version::parse(APP_VERSION).map_err(|_| ERR_VERSION_INVALID.to_owned())
}

/// 读取响应体并强制 1 MiB 上限（多读 1 字节用于判定越界）。
#[cfg(any(test, not(feature = "migration-fixture")))]
fn read_body(reader: impl Read) -> Result<Vec<u8>, String> {
    let mut limited = reader.take(MAX_BODY_BYTES + 1);
    let mut bytes = Vec::new();
    limited
        .read_to_end(&mut bytes)
        .map_err(|_| ERR_REQUEST_FAILED.to_owned())?;
    if bytes.len() as u64 > MAX_BODY_BYTES {
        return Err(ERR_RESPONSE_TOO_LARGE.to_owned());
    }
    Ok(bytes)
}

/// 解析响应 JSON：校验字段、URL 白名单、tag 一致性并按 semver 比较。
#[cfg(any(test, not(feature = "migration-fixture")))]
fn parse_release(body: &[u8], current: &Version) -> Result<Release, String> {
    if body.len() as u64 > MAX_BODY_BYTES {
        return Err(ERR_RESPONSE_TOO_LARGE.to_owned());
    }
    let json: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| ERR_RESPONSE_INVALID.to_owned())?;
    let tag = json
        .get("tag_name")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ERR_RESPONSE_INVALID.to_owned())?;
    let url = json
        .get("html_url")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| ERR_RESPONSE_INVALID.to_owned())?;
    let version = parse_tag(tag).ok_or_else(|| ERR_VERSION_INVALID.to_owned())?;
    if !allowed(url) {
        return Err(ERR_URL_NOT_ALLOWED.to_owned());
    }
    if url != format!("{HOME}{TAG_PREFIX}{tag}") {
        return Err(ERR_TAG_MISMATCH.to_owned());
    }
    Ok(Release {
        version: version.to_string(),
        url: url.to_owned(),
        newer: version.cmp_precedence(current).is_gt(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn json(tag: &str, url: &str) -> Vec<u8> {
        serde_json::json!({ "tag_name": tag, "html_url": url })
            .to_string()
            .into_bytes()
    }

    fn tag_url(tag: &str) -> String {
        format!("{HOME}{TAG_PREFIX}{tag}")
    }

    fn current() -> Version {
        Version::parse(env!("CARGO_PKG_VERSION")).expect("当前版本应为合法 semver")
    }

    fn expect_err(body: &[u8], current: &Version, expected: &str) {
        match parse_release(body, current) {
            Ok(release) => panic!("预期失败 {expected}，却得到 {release:?}"),
            Err(code) => assert_eq!(code, expected),
        }
    }

    #[test]
    fn check_returns_offline_without_network_in_test_build() {
        assert_eq!(check(""), Err("offline".to_owned()));
        assert_eq!(check("http://127.0.0.1:7890"), Err("offline".to_owned()));
        assert_eq!(
            check("https://sentinel.invalid:1"),
            Err("offline".to_owned())
        );
    }

    #[test]
    fn home_derives_expected_release_api_url() {
        assert_eq!(
            current_version().unwrap().to_string(),
            env!("CARGO_PKG_VERSION")
        );
        assert_eq!(HOME, "https://github.com/zihaveaDream/keyden");
        assert_eq!(
            releases_url().expect("HOME 应能推导仓库地址"),
            "https://api.github.com/repos/zihaveaDream/keyden/releases/latest"
        );
    }

    #[test]
    fn newer_release_returns_normalized_version_and_original_url() {
        let body = json("v9.9.9", &tag_url("v9.9.9"));
        let release = parse_release(&body, &current()).expect("合法响应应解析成功");
        assert_eq!(release.version, "9.9.9");
        assert_eq!(release.url, tag_url("v9.9.9"));
        assert!(release.newer);

        let plain = json("9.9.9", &tag_url("9.9.9"));
        let release = parse_release(&plain, &current()).expect("无 v 前缀应解析成功");
        assert_eq!(release.version, "9.9.9");
        assert_eq!(release.url, tag_url("9.9.9"));
        assert!(release.newer);
    }

    #[test]
    fn equal_or_older_version_is_not_newer() {
        let version = env!("CARGO_PKG_VERSION");
        for tag in [version.to_owned(), format!("v{version}")] {
            let body = json(&tag, &tag_url(&tag));
            let release = parse_release(&body, &current()).expect("相等版本应解析成功");
            assert_eq!(release.version, version);
            assert_eq!(release.url, tag_url(&tag));
            assert!(!release.newer, "tag={tag}");
        }

        let older = json("v0.0.1", &tag_url("v0.0.1"));
        let release = parse_release(&older, &current()).expect("旧版本应解析成功");
        assert!(!release.newer);
    }

    #[test]
    fn prerelease_and_build_metadata_follow_semver_precedence() {
        let stable = Version::parse("0.1.0").expect("夹具版本应合法");
        // 预发布低于同号正式版。
        let lower = json("v0.1.0-rc.1", &tag_url("v0.1.0-rc.1"));
        let release = parse_release(&lower, &stable).expect("预发布应解析成功");
        assert_eq!(release.version, "0.1.0-rc.1");
        assert!(!release.newer);

        // 预发布高于当前正式版。
        let higher = json("v0.2.0-beta.1", &tag_url("v0.2.0-beta.1"));
        let release = parse_release(&higher, &stable).expect("预发布应解析成功");
        assert_eq!(release.version, "0.2.0-beta.1");
        assert!(release.newer);

        // 同一基础版本下 rc.2 高于 rc.1，正式版高于预发布。
        let rc1 = Version::parse("1.0.0-rc.1").expect("夹具版本应合法");
        let rc2 = json("v1.0.0-rc.2", &tag_url("v1.0.0-rc.2"));
        let release = parse_release(&rc2, &rc1).expect("预发布应解析成功");
        assert_eq!(release.version, "1.0.0-rc.2");
        assert!(release.newer);

        let stable_release = json("v1.0.0", &tag_url("v1.0.0"));
        let release = parse_release(&stable_release, &rc1).expect("正式版应解析成功");
        assert!(release.newer);

        // 构建元数据不参与优先级比较：与当前版本相等而非更新。
        let build = json("v0.1.0+build.7", &tag_url("v0.1.0+build.7"));
        let release = parse_release(&build, &stable).expect("构建元数据应解析成功");
        assert_eq!(release.version, "0.1.0+build.7");
        assert!(!release.newer);
    }

    #[test]
    fn invalid_versions_are_rejected_with_version_invalid() {
        for tag in [
            "", "v", "nightly", "1.2", "01.2.3", "1.2.3.4", "v v1.0.0", "V1.0.0", " 1.0.0",
            "1.0.0 ",
        ] {
            let body = json(tag, &tag_url(tag));
            expect_err(&body, &current(), "version_invalid");
        }
    }

    #[test]
    fn malformed_response_returns_response_invalid() {
        let cases: [&[u8]; 8] = [
            b"",
            b"not json",
            b"[]",
            br#"{"html_url":"https://github.com/zihaveaDream/keyden"}"#,
            br#"{"tag_name":1}"#,
            br#"{"tag_name":"v1.0.0"}"#,
            br#"{"tag_name":"v1.0.0","html_url":5}"#,
            br#"{"tag_name":null,"html_url":null}"#,
        ];
        for body in cases {
            expect_err(body, &current(), "response_invalid");
        }
    }

    #[test]
    fn response_html_url_must_be_allowed_and_match_tag() {
        for url in [
            "https://evil.example/zihaveaDream/keyden/releases/tag/v1.0.0".to_owned(),
            "http://github.com/zihaveaDream/keyden/releases/tag/v1.0.0".to_owned(),
            format!("{}?tab=readme", tag_url("v1.0.0")),
            format!("{}#notes", tag_url("v1.0.0")),
            format!("{}/extra", tag_url("v1.0.0")),
        ] {
            let body = json("v1.0.0", &url);
            expect_err(&body, &current(), "url_not_allowed");
        }

        // HOME 本身通过 allowed 校验，但不是带 tag 的发布页。
        let home_body = json("v1.0.0", HOME);
        expect_err(&home_body, &current(), "tag_mismatch");

        // html_url 与 tag_name 的标签必须完全一致（含 v 前缀形态）。
        for (tag, url_tag) in [
            ("v1.0.0", "v1.0.1"),
            ("1.0.0", "v1.0.0"),
            ("v1.0.0", "1.0.0"),
        ] {
            let body = json(tag, &tag_url(url_tag));
            expect_err(&body, &current(), "tag_mismatch");
        }
    }

    #[test]
    fn allowed_accepts_only_home_and_exact_release_tag_urls() {
        assert!(allowed(HOME));
        for tag in [
            "1.2.3",
            "v1.2.3",
            "0.0.0",
            "1.2.3-rc.1",
            "v1.2.3-beta.2",
            "1.2.3+build.5",
            "v10.20.30-rc.1+meta",
        ] {
            assert!(allowed(&tag_url(tag)), "应允许 tag={tag}");
        }
    }

    #[test]
    fn allowed_rejects_queries_spaces_backslashes_percent_fragments_and_other_hosts() {
        let rejected = [
            String::new(),
            HOME.to_owned() + "/",
            HOME.to_owned() + "//",
            HOME.to_owned() + "/releases",
            HOME.to_owned() + "/releases/tag",
            HOME.to_owned() + "/releases/tag/",
            format!("{HOME}/releases/tag/v"),
            format!("{HOME}/releases/tag/1.2"),
            format!("{HOME}/releases/tag/01.2.3"),
            format!("{HOME}/releases/tag/v1.2.3.4"),
            format!("{HOME}/releases/tag/vv1.2.3"),
            format!("{HOME}/releases/tag/V1.2.3"),
            format!("{HOME}/releases/tag/v1.2.3/"),
            format!("{HOME}/releases/tag/v1.2.3/assets"),
            format!("{HOME}/releases/tag/v1.2.3?x=1"),
            format!("{HOME}/releases/tag/1.2.3?"),
            format!("{HOME}/releases/tag/1.2.3#notes"),
            format!("{HOME}/releases/tag/1.2.3%20"),
            format!("{HOME}?tab=readme"),
            format!("{HOME}#readme"),
            format!("{HOME} releases/tag/1.2.3"),
            format!(" {HOME}"),
            format!("{HOME} "),
            format!("{HOME}\\releases\\tag\\1.2.3"),
            format!("{HOME}/releases/tag/1.2.3\\.."),
            format!("{HOME}/../other/releases/tag/1.2.3"),
            format!("{HOME}/releases/tag/1.2.3\n"),
            HOME.replace("https://", "http://"),
            HOME.replace("github.com", "evil.example"),
            HOME.replace("github.com", "GitHub.com"),
            "https://github.com/other/keyden/releases/tag/1.2.3".to_owned(),
            "https://github.com/zihaveaDream/keyden-other/releases/tag/1.2.3".to_owned(),
            "https://evil.example/zihaveaDream/keyden".to_owned(),
            "javascript:alert(1)".to_owned(),
            "file:///zihaveaDream/keyden".to_owned(),
        ];
        for url in rejected {
            assert!(!allowed(&url), "应拒绝 url={url:?}");
        }
    }

    #[test]
    fn response_size_is_capped_at_one_mebibyte() {
        assert_eq!(MAX_BODY_BYTES, 1024 * 1024);

        // 流读取：恰好 1 MiB 通过，多 1 字节返回固定错误。
        let exact = vec![b' '; MAX_BODY_BYTES as usize];
        let read = read_body(Cursor::new(&exact)).expect("恰好 1 MiB 应通过");
        assert_eq!(read.len() as u64, MAX_BODY_BYTES);
        let over = vec![b' '; MAX_BODY_BYTES as usize + 1];
        assert_eq!(
            read_body(Cursor::new(&over)).expect_err("超过 1 MiB 应失败"),
            "response_too_large"
        );

        // 合成 JSON 填充到上限：恰好 1 MiB 可解析，多 1 字节拒绝。
        let base = json("v9.9.9", &tag_url("v9.9.9"));
        let mut padded = base.clone();
        padded.resize(MAX_BODY_BYTES as usize, b' ');
        let release = parse_release(&padded, &current()).expect("上限内 JSON 应解析成功");
        assert_eq!(release.version, "9.9.9");
        padded.push(b' ');
        assert_eq!(
            parse_release(&padded, &current()).expect_err("合法但超限应失败"),
            "response_too_large"
        );
        let mut too_big = base;
        too_big.resize(MAX_BODY_BYTES as usize + 1, b' ');
        expect_err(&too_big, &current(), "response_too_large");
    }

    #[test]
    fn empty_proxy_builds_direct_agent_and_invalid_proxy_returns_fixed_code() {
        assert!(build_agent("").is_ok());
        assert!(build_agent("   ").is_ok());
        assert!(build_agent("http://127.0.0.1:7890").is_ok());
        assert!(build_agent("socks5://127.0.0.1:1080").is_ok());

        for proxy in [
            "https://127.0.0.1:7890",
            "ftp://127.0.0.1:2121",
            "socks6://127.0.0.1:1080",
            "http://sentinel-secret@127.0.0.1:7890",
        ] {
            let err = build_agent(proxy).err().expect("无效代理应失败");
            assert_eq!(err, "proxy_invalid", "无效代理应返回固定错误码");
            // 错误短码不得回显代理内容。
            assert!(!err.contains("sentinel-secret"));
            assert!(!err.contains("127.0.0.1"));
        }
    }

    #[test]
    fn error_codes_are_short_fixed_tokens() {
        let codes = [
            ERR_OFFLINE,
            ERR_HOME_INVALID,
            ERR_PROXY_INVALID,
            ERR_REQUEST_FAILED,
            ERR_RESPONSE_TOO_LARGE,
            ERR_RESPONSE_INVALID,
            ERR_URL_NOT_ALLOWED,
            ERR_TAG_MISMATCH,
            ERR_VERSION_INVALID,
        ];
        for code in codes {
            assert!(!code.is_empty() && code.len() <= 24);
            assert!(
                code.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "code={code}"
            );
        }
        assert_eq!(ERR_OFFLINE, "offline");
    }
}

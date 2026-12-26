//! 合成库生成器（迁移验收基线）：仅在开启 migration-fixture 特性时执行，否则直接报错退出。
//! 用法：`cargo run --example migration_fixture --features migration-fixture -- <0|20|200|1000>`

use std::error::Error;

#[cfg(feature = "migration-fixture")]
use keyden_core::base32;
#[cfg(feature = "migration-fixture")]
use keyden_core::models::{Token, Vault};
#[cfg(feature = "migration-fixture")]
use keyden_core::settings::{Language, Settings};
#[cfg(feature = "migration-fixture")]
use keyden_core::store::VaultStore;

#[cfg(feature = "migration-fixture")]
fn main() -> Result<(), Box<dyn Error>> {
    // 仅接受单参数，且必须是约定数量之一
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 1 {
        return Err("需要且仅需要一个参数：0/20/200/1000".into());
    }
    let count: usize = match args[0].as_str() {
        "0" => 0,
        "20" => 20,
        "200" => 200,
        "1000" => 1000,
        _ => return Err("参数仅支持 0/20/200/1000".into()),
    };

    // 已有保管库或设置文件时拒绝覆盖
    let store = VaultStore::new();
    if store.path().try_exists()? {
        return Err("保管库文件已存在，拒绝覆盖".into());
    }
    if keyden_core::paths::settings_file().try_exists()? {
        return Err("设置文件已存在，拒绝覆盖".into());
    }

    // 生成账户：分组序号 i/5，序号从 0 起，周期按 1/15/30/60/3600 循环
    let periods: [i32; 5] = [1, 15, 30, 60, 3600];
    // 未指定时保留原合成库，布局和热路径采样只改变本次隔离进程生成的数据。
    let scenario = std::env::var("KEYDEN_FIXTURE_CASE").unwrap_or_default();
    if !matches!(scenario.as_str(), "" | "bench" | "layout") {
        return Err("未知的合成库场景".into());
    }
    let mut vault = Vault::new();
    for i in 0..count {
        let mut payload = b"keyden-migration-baseline:".to_vec();
        payload.extend_from_slice(&(i as u64).to_be_bytes());
        let secret = base32::encode(&payload);
        let mut token = Token::new(
            &format!("Provider-{}", i / 5),
            &format!("测试账户-{:04}", i),
            "",
            &secret,
        );
        token.period = periods[i % 5];
        if scenario == "bench" {
            token.period = 3600;
        } else if scenario == "layout" {
            let row = i % 8;
            let (issuer, label, account) = [
                (
                    "GitHub",
                    "工作",
                    "alexander.long.account.name@engineering.example.com",
                ),
                ("GitHub", "Personal", "alexander@example.org"),
                (
                    "Google",
                    "Workspace",
                    "a.very.long.account.name@example.com",
                ),
                ("Microsoft", "Admin", "admin@example.org"),
                ("Cloudflare", "DNS", "operations@example.org"),
                ("Northstar", "个人", "测试账户"),
                ("Blue Studio", "Design", "designer@example.org"),
                ("Contoso", "Sales", "sales@example.org"),
            ][row];
            token.issuer = issuer.to_string();
            token.label = label.to_string();
            token.account = if i < 8 {
                account.to_string()
            } else {
                let user = account.split_once('@').map_or(account, |(name, _)| name);
                format!("{user}+{i}@example.net")
            };
            if i >= 8 {
                token.label = format!("Team {}", i / 8);
            }
            token.digits = [8, 7, 6][i % 3];
            token.period = if row < 3 { 3600 } else { periods[(i + 1) % 5] };
            if i < 3 {
                // 使用当期真实 TOTP 构造前导零场景，禁止向日志输出密钥与验证码。
                let now = keyden_core::unix_now();
                let mut matched = false;
                for salt in 0..256u16 {
                    let mut sample = payload.clone();
                    sample.extend_from_slice(&salt.to_be_bytes());
                    token.secret = base32::encode(&sample);
                    if keyden_core::otp::generate_code_for(&token, now)
                        .is_some_and(|s| s.starts_with('0'))
                    {
                        matched = true;
                        break;
                    }
                }
                if !matched {
                    return Err("前导零样例生成失败".into());
                }
            }
        }
        vault.add_token(token)?;
    }

    // 关闭自动同步与热键，界面语言固定为简体中文
    let mut settings = Settings::default();
    settings.auto_sync = false;
    settings.hotkey_enabled = false;
    settings.language = Language::ZhCn;
    settings.save()?;

    store.save(&mut vault)?;

    // 回读校验：账户数、账户顺序（按 id 序列比对）
    let loaded = store.load()?;
    if loaded.tokens.len() != count {
        return Err(format!("账户数量不符：期望 {}，实际 {}", count, loaded.tokens.len()).into());
    }
    let order_matches = vault
        .tokens
        .iter()
        .map(|t| t.id.as_str())
        .eq(loaded.tokens.iter().map(|t| t.id.as_str()));
    if !order_matches {
        return Err("账户顺序不一致".into());
    }

    println!("{}", count);
    Ok(())
}

#[cfg(not(feature = "migration-fixture"))]
fn main() -> Result<(), Box<dyn Error>> {
    Err("需开启 migration-fixture 特性后运行".into())
}

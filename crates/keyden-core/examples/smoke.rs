//! 端到端冒烟测试：填充演示保管库（受 KEYDEN_DATA_DIR 隔离）
//!
//! 用法：
//!   KEYDEN_DATA_DIR=<tmp> cargo run -p keyden-core --example smoke -- add
//!   KEYDEN_DATA_DIR=<tmp> cargo run -p keyden-core --example smoke -- show

use keyden_core::models::{TOTPAlgorithm, Token};
use keyden_core::otp;
use keyden_core::store::VaultStore;
use keyden_core::unix_now;

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let store = VaultStore::new();
    match mode.as_str() {
        "add" => {
            let mut vault = store.load().expect("加载保管库失败");
            vault
                .add_token(Token::new(
                    "GitHub",
                    "dev@example.com",
                    "",
                    "JBSWY3DPEHPK3PXP",
                ))
                .unwrap();
            vault
                .add_token(Token::with_options(
                    "Okta",
                    "work@corp.com",
                    "",
                    "JBSWY3DPEHPK3PXQ",
                    8,
                    60,
                    TOTPAlgorithm::Sha256,
                ))
                .unwrap();
            vault.tokens[0].is_pinned = true;
            store.save(&mut vault).expect("保存失败");
            println!(
                "已写入 {} 个 token → {}",
                vault.tokens.len(),
                store.path().display()
            );
        }
        "show" => {
            let vault = store.load().expect("加载保管库失败");
            let now = unix_now();
            for t in vault.sorted_tokens() {
                println!(
                    "{}{} -> {} ({}s)",
                    if t.is_pinned { "📌 " } else { "" },
                    t.cli_name(),
                    otp::generate_code_for(t, now).unwrap_or_default(),
                    otp::remaining_seconds(t.period, now)
                );
            }
        }
        _ => eprintln!("用法: smoke <add|show>"),
    }
}

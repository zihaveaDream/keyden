//! keyden CLI — TOTP 验证码生成器（与 GUI 共享 keyden-core，
//! 直接解密 %APPDATA%\keyden\vault.enc，无需 GUI 运行）。
//! 行为对齐 macOS 版 KeydenCLI/main.swift。

use clap::{Parser, Subcommand};
use keyden_core::models::{Token, Vault};
use keyden_core::otp;
use keyden_core::store::VaultStore;
use keyden_core::unix_now;

#[derive(Parser)]
#[command(
    name = "keyden",
    version,
    about = "keyden CLI - TOTP Code Generator",
    disable_help_subcommand = true
)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// 获取账户的当前验证码（支持 issuer:account / issuer account / 单名称）
    Get {
        /// 账户名、issuer:account 或多个词
        name: Vec<String>,
    },
    /// 同 get
    Code { name: Vec<String> },
    /// 列出全部账户与当前验证码
    #[command(alias = "ls")]
    List,
    /// 按名称搜索账户
    Search { query: Vec<String> },
    /// 显示版本
    Version,
    /// 显示帮助
    Help,
}

fn main() {
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    // 未知首个参数视作 get 的账户名（keyden GitHub == keyden get GitHub）
    let known = ["get", "code", "list", "ls", "search", "help", "version"];
    let args: Vec<String> = if !raw_args.is_empty()
        && !raw_args[0].starts_with('-')
        && !known.contains(&raw_args[0].to_lowercase().as_str())
    {
        std::iter::once("get".to_string()).chain(raw_args).collect()
    } else {
        raw_args
    };

    let cli = Cli::parse_from(std::iter::once("keyden".to_string()).chain(args));

    let result = match cli.command {
        Some(Command::Get { name }) | Some(Command::Code { name }) => {
            if name.is_empty() {
                eprintln!("Error: Missing account name");
                print_usage();
                std::process::exit(1);
            }
            run_get(&name)
        }
        Some(Command::List) => run_list(),
        Some(Command::Search { query }) => {
            if query.is_empty() {
                eprintln!("Error: Missing search query");
                std::process::exit(1);
            }
            run_search(&query.join(" "))
        }
        Some(Command::Version) => {
            println!("keyden CLI v{}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Some(Command::Help) => {
            print_usage();
            Ok(())
        }
        None => {
            print_usage();
            Ok(())
        }
    };

    if let Err(msg) = result {
        eprintln!("Error: {}", msg);
        std::process::exit(1);
    }
}

fn load_vault() -> Result<Vault, String> {
    VaultStore::new()
        .load()
        .map_err(|e| format!("无法加载保管库: {}", e))
}

fn run_get(parts: &[String]) -> Result<(), String> {
    let vault = load_vault()?;
    let (issuer, account) = parse_query(parts);
    let matches = find_tokens(issuer.as_deref(), account.as_deref(), &vault.tokens);

    if matches.is_empty() {
        return Err(format!("Account not found: {}", parts.join(" ")));
    }

    if matches.len() > 1 {
        eprintln!("Multiple accounts found. Please be more specific:");
        let now = unix_now();
        for (index, token) in matches.iter().enumerate() {
            let code = otp::generate_code_for(token, now).unwrap_or_else(|| "------".into());
            eprintln!(
                "  [{}] {}:{} -> {}",
                index + 1,
                token.issuer,
                token.account,
                code
            );
        }
        eprintln!();
        eprintln!("Use: keyden get \"issuer:account\" or keyden get issuer account");
        std::process::exit(1);
    }

    let token = matches[0];
    match otp::generate_code_for(token, unix_now()) {
        Some(code) => {
            println!("{}", code);
            Ok(())
        }
        None => {
            eprintln!("Error: Failed to generate code");
            std::process::exit(1);
        }
    }
}

/// 对齐 parseQuery：优先 issuer:account，其次两参数形式，最后单查询
fn parse_query(parts: &[String]) -> (Option<String>, Option<String>) {
    let joined = parts.join(" ");
    if let Some((issuer, account)) = joined.split_once(':') {
        if !issuer.trim().is_empty() {
            return (
                Some(issuer.trim().to_owned()),
                Some(account.trim().to_owned()),
            );
        }
    }
    if parts.len() >= 2 {
        let issuer = parts[0].clone();
        let account = parts[1..].join(" ");
        return (Some(issuer), Some(account));
    }
    (Some(joined), None)
}

/// 已小写的 ASCII 字段直接借用，其他字段保留 Unicode 小写语义。
fn folded(value: &str) -> std::borrow::Cow<'_, str> {
    if value.is_ascii() && !value.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Borrowed(value)
    } else {
        std::borrow::Cow::Owned(value.to_lowercase())
    }
}

/// 按原版匹配优先级保留最佳一组引用，双条件精确命中只返回第一项。
fn find_tokens<'a>(
    issuer: Option<&str>,
    account: Option<&str>,
    tokens: &'a [Token],
) -> Vec<&'a Token> {
    let Some(issuer) = issuer else {
        return Vec::new();
    };
    let query = folded(issuer);
    let account = account.map(folded);
    let mut matches = Vec::new();
    let mut best = u8::MAX;
    for token in tokens {
        let provider = folded(&token.issuer);
        if let Some(account) = &account {
            if !provider.contains(query.as_ref()) {
                continue;
            }
            let name = folded(&token.account);
            if &name == account && provider == query {
                return vec![token];
            }
            if name.contains(account.as_ref()) {
                matches.push(token);
            }
            continue;
        }
        let rank = if provider == query {
            0
        } else if best == 0 {
            continue;
        } else if provider.contains(query.as_ref()) {
            1
        } else if best <= 1 {
            continue;
        } else {
            let label = token.display_name().to_lowercase();
            if label == query {
                2
            } else if best >= 3 && label.contains(query.as_ref()) {
                3
            } else if best >= 4 && folded(&token.account).contains(query.as_ref()) {
                4
            } else {
                continue;
            }
        };
        if rank < best {
            matches.clear();
            best = rank;
        }
        matches.push(token);
    }
    matches
}

fn run_list() -> Result<(), String> {
    let vault = load_vault()?;
    if vault.tokens.is_empty() {
        return Err("No accounts found. Add accounts in the keyden app.".to_string());
    }

    let now = unix_now();
    let mut sorted: Vec<&Token> = vault.tokens.iter().collect();
    sorted.sort_by_key(|t| t.sort_order);

    for token in sorted {
        let code = otp::generate_code_for(token, now).unwrap_or_else(|| "------".into());
        let remaining = otp::remaining_seconds(token.period, now);
        let pin = if token.is_pinned { "📌 " } else { "" };
        println!("{}{} -> {} ({}s)", pin, token.cli_name(), code, remaining);
    }
    Ok(())
}

fn run_search(query: &str) -> Result<(), String> {
    let vault = load_vault()?;
    let ql = folded(query);
    let mut matches = vault
        .tokens
        .iter()
        .filter(|t| {
            folded(&t.issuer).contains(ql.as_ref())
                || folded(&t.account).contains(ql.as_ref())
                || t.display_name().to_lowercase().contains(ql.as_ref())
        })
        .peekable();

    if matches.peek().is_none() {
        return Err(format!("Account not found: {}", query));
    }

    let now = unix_now();
    for token in matches {
        let code = otp::generate_code_for(token, now).unwrap_or_else(|| "------".into());
        let remaining = otp::remaining_seconds(token.period, now);
        println!("{} -> {} ({}s)", token.cli_name(), code, remaining);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn query_rank_stable_order_and_duplicate_pairs() {
        let tokens = [
            Token::new("A", "test", "other", ""),
            Token::new("B", "1", "test", ""),
            Token::new("test site", "2", "", ""),
            Token::new("TEST", "3", "", ""),
            Token::new("test", "3", "", ""),
        ];
        for n in 1..=4 {
            let found = find_tokens(Some("Test"), None, &tokens[..n]);
            assert_eq!(found.len(), 1);
            assert!(std::ptr::eq(found[0], &tokens[n - 1]));
        }
        let both = find_tokens(Some("test"), None, &tokens);
        assert_eq!(both.len(), 2);
        assert!(std::ptr::eq(both[1], &tokens[4]));
        let exact = find_tokens(Some("test"), Some("3"), &tokens);
        assert_eq!(exact.len(), 1);
        assert!(std::ptr::eq(exact[0], &tokens[3]));
        assert!(find_tokens(Some("none"), None, &tokens).is_empty());
    }

    #[test]
    fn unicode_query_and_colons_are_preserved() {
        let tokens = [Token::new("通讯É", "Work:mail", "", "")];
        let (issuer, account) = parse_query(&[" 通讯é : work:mail ".into()]);
        assert_eq!(
            find_tokens(issuer.as_deref(), account.as_deref(), &tokens).len(),
            1
        );
        assert_eq!(find_tokens(Some("讯"), Some("Mai"), &tokens).len(), 1);
    }
}

fn print_usage() {
    println!(
        "keyden CLI - TOTP Code Generator

USAGE:
    keyden <command> [arguments]

COMMANDS:
    get <name>              Get TOTP code for an account
    get <issuer>:<account>  Get code with specific issuer and account
    get <issuer> <account>  Same as above (space separated)
    list                    List all accounts with current codes
    search <query>          Search accounts by name
    help                    Show this help message
    version                 Show version

EXAMPLES:
    keyden get GitHub                    # If only one GitHub account
    keyden get GitHub:user@example.com   # Specific account
    keyden get GitHub user@example.com   # Same as above
    keyden get \"Google:work@company.com\" # Use quotes if needed
    keyden GitHub                        # Shorthand for 'get'
    keyden list
    keyden search google

TIPS:
    - Use \"issuer:account\" format when you have multiple accounts
    - Account matching is case-insensitive
    - Partial matches work (e.g., 'git' matches 'GitHub')
    - If multiple matches found, all will be shown"
    );
}

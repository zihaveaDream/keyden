//! 迁移基线集成测试：多规模账户的保存/加载往返与验证码稳定性。
//! 仅使用显式临时路径，不触碰默认存储；不输出任何密钥或验证码内容。

use keyden_core::base32;
use keyden_core::crypto;
use keyden_core::models::{Token, Vault};
use keyden_core::otp;
use keyden_core::store::VaultStore;

#[test]
fn migration_baseline_scales() {
    // 规模与周期轮换序列
    let scales = [0usize, 20, 200, 1000];
    let periods = [1i32, 15, 30, 60, 3600];

    for &scale in &scales {
        // 每个规模独立的临时目录与密钥
        let dir = std::env::temp_dir().join(format!(
            "keyden-migration-baseline-{}",
            uuid::Uuid::new_v4()
        ));
        let store = VaultStore::with_path(dir.join("vault.enc"));
        let key = crypto::generate_key();

        let mut vault = Vault::new();
        for i in 0..scale {
            // 固定前缀 + 序号字节编码为 Base32，保证各账户 secret 唯一
            let mut raw = b"keyden-migration-baseline:".to_vec();
            raw.extend_from_slice(&(i as u64).to_be_bytes());
            let secret = base32::encode(&raw);

            // 账户名含中文与序号
            let account = format!("迁移账户{}", i);
            let mut token = Token::new("迁移基线", &account, "", &secret);
            token.period = periods[i % periods.len()];
            vault.add_token(token).unwrap();
        }

        // 保存前记录原始 ID 顺序
        let original_ids: Vec<String> = vault.tokens.iter().map(|t| t.id.clone()).collect();
        assert_eq!(original_ids.len(), scale);

        // 保存一次（自增版本）
        store.save_with_key(&mut vault, &key, true).unwrap();

        // 加载两次
        let loaded_first = store.load_with_key(&key).unwrap();
        let loaded_second = store.load_with_key(&key).unwrap();

        // 版本为 2
        assert_eq!(loaded_first.vault_version, 2);
        assert_eq!(loaded_second.vault_version, 2);

        // 原始 ID 顺序一致
        assert_eq!(loaded_first.tokens.len(), scale);
        assert_eq!(loaded_second.tokens.len(), scale);
        let first_ids: Vec<String> = loaded_first.tokens.iter().map(|t| t.id.clone()).collect();
        let second_ids: Vec<String> = loaded_second.tokens.iter().map(|t| t.id.clone()).collect();
        assert!(
            first_ids == original_ids,
            "规模 {} 首次加载 ID 顺序不一致",
            scale
        );
        assert!(
            second_ids == original_ids,
            "规模 {} 二次加载 ID 顺序不一致",
            scale
        );

        // 各账户 59 与 60 秒的验证码非空，且两次加载结果一致
        for (t1, t2) in loaded_first.tokens.iter().zip(loaded_second.tokens.iter()) {
            for time in [59u64, 60u64] {
                let c1 = otp::generate_code_for(t1, time);
                let c2 = otp::generate_code_for(t2, time);
                assert!(
                    c1.is_some() && c2.is_some(),
                    "规模 {} 周期 {} 时间 {} 验证码生成失败",
                    scale,
                    t1.period,
                    time
                );
                let c1 = c1.unwrap();
                let c2 = c2.unwrap();
                assert!(!c1.is_empty() && !c2.is_empty());
                assert!(
                    c1 == c2,
                    "规模 {} 周期 {} 时间 {} 两次加载验证码不一致",
                    scale,
                    t1.period,
                    time
                );
            }
        }

        // 随机错误密钥读取报错
        let mut wrong_key = crypto::generate_key();
        if wrong_key == key {
            wrong_key[0] ^= 1;
        }
        assert!(store.load_with_key(&wrong_key).is_err());
    }
}

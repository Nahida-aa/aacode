//! 一次性配对码：有 TTL、有尝试次数上限，用掉或过期后自动换新（R3/R6）。
//!
//! 码只出现在 server 终端的输出里（不进日志文件、不进 URL），用一次即失效；
//! 换新时把新码打到终端，长期运行的 server 也能随时配对新设备。

use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

/// 字母表去掉了容易看错的 `0/O/1/I`。
const ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// 码长：32^8 ≈ 1.1e12，配合尝试次数上限足够（LAN 直连阶段）。
pub const CODE_LEN: usize = 8;

/// 有效期：够用户从终端抄到另一台设备，又不至于长期可用。
pub const TTL: Duration = Duration::from_secs(10 * 60);

/// 单个码允许的错误尝试次数；用完后换新码，避免被慢慢爆破。
pub const MAX_ATTEMPTS: u32 = 10;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PairingError {
    /// 已经被用掉。
    Consumed,
    /// 超过有效期。
    Expired,
    /// 错误尝试次数用完。
    Exhausted,
    /// 本次输入不对（还有剩余次数）。
    Mismatch,
}

struct Pairing {
    code: String,
    issued: Instant,
    attempts_left: u32,
    consumed: bool,
}

impl Pairing {
    fn generate() -> Self {
        Self {
            code: generate_code(),
            issued: Instant::now(),
            attempts_left: MAX_ATTEMPTS,
            consumed: false,
        }
    }

    fn verify_at(&mut self, candidate: &str, now: Instant) -> Result<(), PairingError> {
        if self.consumed {
            return Err(PairingError::Consumed);
        }
        if now.duration_since(self.issued) >= TTL {
            return Err(PairingError::Expired);
        }
        if self.attempts_left == 0 {
            return Err(PairingError::Exhausted);
        }
        // 大小写不敏感：用户手抄时大小写不该决定成败。
        let candidate = candidate.trim().to_ascii_uppercase();
        if !super::constant_time_eq(self.code.as_bytes(), candidate.as_bytes()) {
            self.attempts_left -= 1;
            return Err(PairingError::Mismatch);
        }
        self.consumed = true;
        Ok(())
    }
}

fn generate_code() -> String {
    use rand::Rng;
    let mut rng = rand::rng();
    (0..CODE_LEN)
        .map(|_| ALPHABET[rng.random_range(0..ALPHABET.len())] as char)
        .collect()
}

/// 候选值是否「可能是一个配对码」（长度 + 字母表）。
///
/// 不像码的输入（例如 64 位十六进制客户端凭据）不当配对码试，
/// 既不会误报「配对码错误」，也不会消耗尝试次数。
pub fn looks_like_code(candidate: &str) -> bool {
    let candidate = candidate.trim();
    candidate.len() == CODE_LEN
        && candidate
            .bytes()
            .all(|byte| ALPHABET.contains(&byte.to_ascii_uppercase()))
}

/// 一次配对尝试的结果。
pub struct PairingAttempt {
    pub paired: bool,
    /// 失败时还剩几次尝试（只用于 server 终端日志，不回给客户端）。
    pub attempts_left: u32,
    /// 码已作废（用掉 / 过期 / 试完）时换上的新码，调用方打印到终端。
    pub renewed: Option<String>,
}

/// 当前配对码的闸门：所有连接共享同一个码。
pub struct PairingGate {
    current: Mutex<Pairing>,
}

impl PairingGate {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(Pairing::generate()),
        }
    }

    /// 当前有效码（启动时打印用；不参与认证）。
    pub fn current(&self) -> String {
        self.lock().code.clone()
    }

    pub fn verify(&self, candidate: &str) -> PairingAttempt {
        let mut pairing = self.lock();
        match pairing.verify_at(candidate, Instant::now()) {
            Ok(()) => {
                // 用掉即换新：屏幕上始终有一个没用过的码。
                let renewed = rotate(&mut pairing);
                PairingAttempt {
                    paired: true,
                    attempts_left: MAX_ATTEMPTS,
                    renewed: Some(renewed),
                }
            }
            Err(PairingError::Mismatch) => PairingAttempt {
                paired: false,
                attempts_left: pairing.attempts_left,
                renewed: None,
            },
            Err(dead) => {
                let renewed = rotate(&mut pairing);
                eprintln!(
                    "配对码已失效（{}），已更换",
                    match dead {
                        PairingError::Consumed => "已被使用",
                        PairingError::Expired => "超过有效期",
                        PairingError::Exhausted => "错误次数过多",
                        PairingError::Mismatch => unreachable!("上面已单独处理"),
                    }
                );
                PairingAttempt {
                    paired: false,
                    attempts_left: MAX_ATTEMPTS,
                    renewed: Some(renewed),
                }
            }
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Pairing> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn rotate(pairing: &mut Pairing) -> String {
    *pairing = Pairing::generate();
    pairing.code.clone()
}

#[cfg(test)]
mod tests {
    use super::{CODE_LEN, MAX_ATTEMPTS, Pairing, PairingError, PairingGate, TTL, looks_like_code};
    use std::time::{Duration, Instant};

    fn pairing() -> Pairing {
        Pairing {
            code: "ABCD2345".to_owned(),
            issued: Instant::now(),
            attempts_left: MAX_ATTEMPTS,
            consumed: false,
        }
    }

    #[test]
    fn code_has_expected_shape_and_no_confusables() {
        let gate = PairingGate::new();
        let code = gate.current();
        assert_eq!(code.len(), CODE_LEN);
        assert!(!code.chars().any(|c| "01IO".contains(c)), "{code}");
        assert!(looks_like_code(&code));
        assert!(looks_like_code("abcd2345"));
        assert!(!looks_like_code("0000000O"));
        assert!(!looks_like_code(&"a".repeat(64)));
    }

    /// R3：用一次就失效，第二次用同一个码必须失败。
    #[test]
    fn code_is_one_time() {
        let mut pairing = pairing();
        let now = Instant::now();
        assert_eq!(pairing.verify_at("ABCD2345", now), Ok(()));
        assert_eq!(
            pairing.verify_at("ABCD2345", now),
            Err(PairingError::Consumed)
        );
    }

    #[test]
    fn code_expires() {
        let mut pairing = pairing();
        let later = Instant::now() + TTL + Duration::from_secs(1);
        assert_eq!(pairing.verify_at("ABCD2345", later), Err(PairingError::Expired));
    }

    /// R6：错误尝试有上限，试完即失效（不提供继续爆破的反馈）。
    #[test]
    fn wrong_attempts_are_limited() {
        let mut pairing = pairing();
        let now = Instant::now();
        for _ in 0..MAX_ATTEMPTS {
            assert_eq!(pairing.verify_at("ZZZZ9999", now), Err(PairingError::Mismatch));
        }
        assert_eq!(
            pairing.verify_at("ABCD2345", now),
            Err(PairingError::Exhausted)
        );
    }

    #[test]
    fn lowercase_input_is_accepted() {
        let mut pairing = pairing();
        assert_eq!(pairing.verify_at("abcd2345", Instant::now()), Ok(()));
    }

    /// 用掉即换新：终端上始终有一个可用的码，旧码不能再用。
    #[test]
    fn gate_rotates_after_use() {
        let gate = PairingGate::new();
        let first = gate.current();
        let attempt = gate.verify(&first);
        assert!(attempt.paired);
        let renewed = attempt.renewed.expect("用掉后应换新码");
        assert_ne!(renewed, first);
        assert_eq!(gate.current(), renewed);
        // 再拿旧码来必须失败，新码仍可用。
        assert!(!gate.verify(&first).paired);
        assert!(gate.verify(&renewed).paired);
    }
}

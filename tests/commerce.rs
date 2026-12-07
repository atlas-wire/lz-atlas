use lz_atlas::{
    json::*,
    rebates::{self, Split},
    wire::{decimal, units},
};
use std::path::PathBuf;
struct Sandbox(PathBuf);
impl Sandbox {
    fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!("atlas-test-{}-{name}", std::process::id()));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
#[test]
fn conservation_at_every_share_and_wire_boundary() {
    for bps in 0..=10000 {
        let split = Split::new(bps).unwrap();
        for n in [0, 1, 3, 7, 9999, 10000, 123456789, u128::MAX - 1, u128::MAX] {
            let (op, user) = split.allocate(n);
            assert_eq!(op + user, n);
            assert_eq!(
                user,
                n / 10000 * u128::from(10000 - bps) + n % 10000 * u128::from(10000 - bps) / 10000
            );
        }
    }
    assert_eq!(Split::default().allocate(400000000), (120000000, 280000000));
    assert!(Split::new(10001).is_err());
}
#[test]
fn changing_a_future_week_preserves_closed_allocations() {
    let dir = Sandbox::new("settlement");
    let p = &dir.0;
    let day = rebates::monday("2020-01-06").unwrap();
    let start = day as u64 * 86400000;
    let end = start + 604800000;
    let account = "0x1111111111111111111111111111111111111111";
    let credit = obj([
        ("payoutId", string("credit-1")),
        ("kind", string("builder_rebate")),
        ("amount", string("20")),
        ("asset", string("USDT")),
        ("assetId", num(1)),
        ("creditedAccountAddress", string(account)),
        ("periodStart", num(start)),
        ("periodEnd", num(end)),
        ("paidAt", num(end + 1000)),
    ]);
    let row = |addr: &str, n: &str| {
        obj([
            ("walletAddress", string(addr)),
            ("builderRebate", string(n)),
        ])
    };
    let mut batch = obj([
        ("chainId", num(33003)),
        ("builderMain", string(account)),
        ("period", string("2020-01-06")),
        ("asset", string("USDT")),
        ("assetId", num(1)),
        ("decimals", num(2)),
        ("credits", J::Arr(vec![credit])),
        ("wallets", J::Arr(vec![row(account, "20")])),
    ]);
    let first = rebates::settle(p, &batch).unwrap();
    assert_eq!(first.text("operator").unwrap(), "6");
    assert_eq!(first.text("user").unwrap(), "14");
    rebates::schedule(p, "2099-01-05", "42.25").unwrap();
    assert_eq!(rebates::policy(p, day).unwrap(), Split::default());
    assert_eq!(
        rebates::policy(p, rebates::monday("2099-01-05").unwrap())
            .unwrap()
            .user_bps(),
        5775
    );
    assert!(rebates::schedule(p, "2020-01-06", "0").is_err());
    assert!(rebates::schedule(p, "2099-01-05", "90").is_err());
    assert_eq!(rebates::settle(p, &batch).unwrap(), first);
    if let J::Obj(m) = &mut batch {
        m.insert("wallets".into(), J::Arr(vec![row(account, "19")]));
    }
    assert!(rebates::settle(p, &batch).is_err());
    if let J::Obj(m) = &mut batch {
        m.insert(
            "wallets".into(),
            J::Arr(vec![row(account, "10"), row(account, "10")]),
        );
    }
    assert!(rebates::settle(p, &batch).is_err());
    if let J::Obj(m) = &mut batch {
        m.insert(
            "wallets".into(),
            J::Arr(vec![row(
                "0x2222222222222222222222222222222222222222",
                "20",
            )]),
        );
    }
    assert!(rebates::settle(p, &batch).is_err());
}
#[test]
fn exact_prices_and_dates() {
    for s in ["", "-1", "2e2", "0.001", ".5", "5."] {
        assert!(units(s, 2).is_err())
    }
    for s in ["2026-12-06", "2026-11-31", "xxxx-00-00", "2024-02-30"] {
        assert!(rebates::monday(s).is_err())
    }
    assert_eq!(decimal(units("3.10", 8).unwrap(), 8).unwrap(), "3.1");
    assert_eq!(decimal(0, 8).unwrap(), "0");
    assert!(decimal(1, 39).is_err());
    let p = Sandbox::new("cash-precision");
    let dust = rebates::quote(
        &p.0,
        rebates::monday("2020-01-06").unwrap(),
        "0.000000000004999999",
        18,
    )
    .unwrap();
    assert_eq!(dust.text("operator").unwrap(), "0.000000000001999999");
    assert_eq!(dust.text("user").unwrap(), "0.000000000003");
    assert_eq!(rebates::monday("1970-01-05").unwrap(), 4);
    assert!(parse("{\"x\":1,\"x\":2}").is_err())
}

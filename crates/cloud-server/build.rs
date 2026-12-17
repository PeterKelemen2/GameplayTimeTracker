// `sqlx::migrate!` embeds the files in `migrations/` at compile time, but Cargo does not know that the
// crate depends on them. Rebuild when a migration is added or changed.
//
// The DB tests need a Postgres named by `DATABASE_URL` (ADR 0036). Without it they are compiled with
// `#[ignore]` and a reason, so `cargo test` passes without Docker and the output says why they did not
// run. See `db_test!` in `src/db/tests.rs`.
fn main() {
    println!("cargo::rerun-if-changed=migrations");
    println!("cargo::rerun-if-env-changed=DATABASE_URL");
    println!("cargo::rustc-check-cfg=cfg(gtt_db_tests)");
    if std::env::var_os("DATABASE_URL").is_some_and(|url| !url.is_empty()) {
        println!("cargo::rustc-cfg=gtt_db_tests");
    }
}

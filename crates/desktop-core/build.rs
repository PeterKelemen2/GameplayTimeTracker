// `sqlx::migrate!` embeds the files in `migrations/` at compile time, but Cargo does not know that the
// crate depends on them. Rebuild when a migration is added or changed.
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}

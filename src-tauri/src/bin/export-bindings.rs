//! Regenerates `src/core/bindings.ts` without starting the app: `pnpm bindings`.

fn main() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../src/core/bindings.ts");
    waft_lib::export_bindings(path);
    println!("wrote {path}");
}

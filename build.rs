fn main() {
    // Migrations are embedded at compile time, so changing one must trigger a rebuild.
    println!("cargo:rerun-if-changed=migrations");
}

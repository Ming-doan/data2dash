fn main() {
    // Migrations are built into the program, so a new file must cause a new build.
    println!("cargo:rerun-if-changed=migrations");
}

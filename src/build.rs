fn main() {
    println!("cargo:rerun-if-changed=src/validity.cpp");
    cc::Build::new()
        .cpp(true)
        .file("src/validity.cpp")
        .flag_if_supported("/EHs")
        .compile("petgraph_validity");
}

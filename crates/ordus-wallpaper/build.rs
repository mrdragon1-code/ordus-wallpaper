fn main() {
    println!("cargo:rerun-if-changed=../../assets/ordus.ico");
    embed_resource::compile("resources.rc", embed_resource::NONE).manifest_required().unwrap();
}

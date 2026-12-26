fn main() {
    println!("cargo:rerun-if-changed=../app/res");
    embed_resource::compile("../app/res/dll.rc", embed_resource::NONE).manifest_required().unwrap();
}

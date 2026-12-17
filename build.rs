/// 监听迁移目录的变化，确保重新编译时嵌入最新 SQL。
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}

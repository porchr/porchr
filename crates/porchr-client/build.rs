// 번역 파일(locales/*.yml)은 t!가 빌드 때 읽는다. 고치면 다시 빌드한다 (ADR-0028)
fn main() {
    println!("cargo:rerun-if-changed=locales");
}

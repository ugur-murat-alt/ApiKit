// The same benchmark tree is compiled against both the PR and the immutable
// base checkout. Select only the extractor spelling exposed by that product.
fn main() {
    let request = "../../crates/apikit/src/request.rs";
    println!("cargo:rerun-if-changed={request}");
    println!("cargo:rustc-check-cfg=cfg(managed_request_scope)");
    let source = std::fs::read_to_string(request).expect("APIKit request coordinator");
    if source.contains("pub struct FromScope<") {
        println!("cargo:rustc-cfg=managed_request_scope");
    }
}

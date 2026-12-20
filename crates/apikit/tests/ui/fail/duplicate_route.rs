fn main() {
    let _ = apikit_rs::routes!(apikit_rs::Api::new("x"), duplicate, duplicate);
}

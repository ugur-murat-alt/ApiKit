fn main() {
    let _ = apikit::routes!(apikit::Api::new("x"), duplicate, duplicate);
}

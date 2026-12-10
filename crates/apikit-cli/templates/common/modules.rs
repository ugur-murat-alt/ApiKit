use apikit::Api;

mod hello;
// apikit:module-declarations

pub fn register(api: Api) -> Api {
    let api = hello::register(api);
    // apikit:module-registration
    api
}

//! Deterministic, non-overwriting scaffolds over the existing embedded runner.
//! Generated modules keep explicit registration markers; no Rust source parser
//! or second route/test registry is introduced into the runtime.

use super::LaunchError;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::BTreeSet,
    ffi::{OsStr, OsString},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

const STATE_FILE: &str = ".apikit-project.json";
const MAX_FILE: u64 = 1024 * 1024;
const MODULES: &str = include_str!("../../../templates/common/modules.rs");
const HELLO: &str = include_str!("../../../templates/common/hello.rs");
const AGENT_GUIDE: &str = include_str!("../../../templates/common/AGENTS.md");
const MINIMAL_MAIN: &str = include_str!("../../../templates/minimal/main.rs");
const SQL_MAIN: &str = include_str!("../../../templates/sql/main.rs");
const ENTERPRISE_MAIN: &str = include_str!("../../../templates/enterprise/main.rs");
const DATABASE: &str = include_str!("../../../templates/sql/database.rs");
const AUTHENTICATION: &str = include_str!("../../../templates/enterprise/authentication.rs");
const MIGRATION: &str = include_str!("../../../templates/sql/0001_create_items.sql");
const MIGRATION_CONFIG: &str = include_str!("../../../templates/sql/apikit.migrations.json");

pub(super) fn handles(command: &OsStr) -> bool {
    command == "new" || command == "add" || command == "generate"
}

#[derive(Default)]
struct Arguments {
    command: String,
    kind: Option<String>,
    name: String,
    template: Option<String>,
    path: Option<PathBuf>,
    source: Option<PathBuf>,
    revision: Option<String>,
    module: Option<String>,
    method: Option<String>,
    route: Option<String>,
    access: Option<String>,
    dry_run: bool,
}

fn parse(args: &[OsString]) -> Result<Arguments, LaunchError> {
    let mut args = args.iter();
    let command = args
        .next()
        .and_then(|arg| arg.to_str())
        .filter(|command| matches!(*command, "new" | "add" | "generate"))
        .ok_or_else(|| LaunchError::usage("expected new, add module or generate endpoint"))?;
    let kind = if command != "new" {
        Some(
            args.next()
                .and_then(|arg| arg.to_str())
                .filter(|kind| {
                    (command == "add" && *kind == "module")
                        || (command == "generate" && *kind == "endpoint")
                })
                .ok_or_else(|| LaunchError::usage("use add module NAME or generate endpoint NAME"))?
                .to_owned(),
        )
    } else {
        None
    };
    let name = args
        .next()
        .and_then(|arg| arg.to_str())
        .filter(|name| valid_name(name, command == "new"))
        .ok_or_else(|| LaunchError::usage("name must be a bounded Rust identifier (project names also allow hyphens), not a keyword or reserved filename"))?;
    let mut parsed = Arguments {
        command: command.into(),
        kind,
        name: name.into(),
        ..Arguments::default()
    };
    let mut seen = BTreeSet::new();
    while let Some(option) = args.next() {
        let option = option
            .to_str()
            .ok_or_else(|| LaunchError::usage("invalid scaffold option"))?;
        if !seen.insert(option) {
            return Err(LaunchError::usage("duplicate scaffold option"));
        }
        if matches!(option, "--json" | "--dry-run") {
            parsed.dry_run |= option == "--dry-run";
            continue;
        }
        let value = args
            .next()
            .ok_or_else(|| LaunchError::usage("scaffold option requires a value"))?;
        match option {
            "--path" => parsed.path = Some(PathBuf::from(value)),
            "--apikit-path" if command == "new" => parsed.source = Some(PathBuf::from(value)),
            "--template" | "--apikit-rev" if command == "new" => {
                let value = value
                    .to_str()
                    .ok_or_else(|| LaunchError::usage("invalid scaffold option value"))?;
                if option == "--template" {
                    parsed.template = Some(value.into());
                } else {
                    parsed.revision = Some(value.into());
                }
            }
            "--module" | "--method" | "--route" | "--access" if command == "generate" => {
                let value = value
                    .to_str()
                    .ok_or_else(|| LaunchError::usage("invalid endpoint option value"))?;
                match option {
                    "--module" => parsed.module = Some(value.into()),
                    "--method" => parsed.method = Some(value.into()),
                    "--route" => parsed.route = Some(value.into()),
                    _ => parsed.access = Some(value.into()),
                }
            }
            _ => {
                return Err(LaunchError::usage(
                    "unsupported scaffold option; see apikit --help",
                ))
            }
        }
    }
    Ok(parsed)
}

fn valid_name(value: &str, project: bool) -> bool {
    const RESERVED: &[&str] = &[
        "as",
        "async",
        "await",
        "break",
        "const",
        "continue",
        "crate",
        "dyn",
        "else",
        "enum",
        "extern",
        "false",
        "fn",
        "for",
        "if",
        "impl",
        "in",
        "let",
        "loop",
        "match",
        "mod",
        "move",
        "mut",
        "pub",
        "ref",
        "return",
        "self",
        "Self",
        "static",
        "struct",
        "super",
        "trait",
        "true",
        "type",
        "unsafe",
        "use",
        "where",
        "while",
        "abstract",
        "become",
        "box",
        "do",
        "final",
        "gen",
        "macro",
        "override",
        "priv",
        "try",
        "typeof",
        "unsized",
        "virtual",
        "yield",
        "std",
        "core",
        "alloc",
        "apikit",
        "apikit-cli",
        "target",
        "build",
        "deps",
        "examples",
    ];
    let lower = value.to_ascii_lowercase();
    let windows_reserved = matches!(lower.as_str(), "con" | "prn" | "aux" | "nul")
        || (lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && matches!(lower.as_bytes()[3], b'1'..=b'9'));
    !value.is_empty()
        && value.len() <= 64
        && value.as_bytes()[0].is_ascii_alphabetic()
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase()
                || byte.is_ascii_digit()
                || byte == b'_'
                || (project && byte == b'-')
        })
        && !RESERVED.contains(&value)
        && !windows_reserved
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Project {
    scaffold_version: u32,
    template: String,
    modules: Vec<String>,
    endpoints: Vec<GeneratedEndpoint>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GeneratedEndpoint {
    method: String,
    route: String,
}

struct Change {
    path: PathBuf,
    original: Option<String>,
    content: String,
}

impl Change {
    fn new(path: impl Into<PathBuf>, content: impl Into<String>) -> Self {
        Self {
            path: path.into(),
            original: None,
            content: content.into(),
        }
    }
}

pub(super) fn run(args: &[OsString]) -> Result<Value, LaunchError> {
    let args = parse(args)?;
    if args.command == "new" {
        create_project(&args)
    } else {
        extend_project(&args)
    }
}

fn io_error() -> LaunchError {
    LaunchError::runtime(
        "scaffold_io",
        "scaffold file operation failed; existing user files were not intentionally replaced",
    )
}

fn safe_absolute(path: &Path) -> Result<PathBuf, LaunchError> {
    let absolute = if path.is_absolute() {
        path.to_owned()
    } else {
        std::env::current_dir().map_err(|_| io_error())?.join(path)
    };
    let mut inspected = PathBuf::new();
    for part in absolute.components() {
        match part {
            Component::ParentDir => {
                return Err(LaunchError::usage(
                    "scaffold paths must not contain parent-directory traversal",
                ))
            }
            Component::CurDir => continue,
            _ => inspected.push(part.as_os_str()),
        }
        match fs::symlink_metadata(&inspected) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(LaunchError::usage(
                    "scaffold paths must not traverse symlinks",
                ))
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(io_error()),
        }
    }
    if inspected.to_str().is_none() {
        return Err(LaunchError::usage(
            "scaffold paths must be UTF-8 for portable project reports",
        ));
    }
    Ok(inspected)
}

fn read_file(path: &Path) -> Result<String, LaunchError> {
    let path = safe_absolute(path)?;
    let metadata = fs::symlink_metadata(&path).map_err(|_| io_error())?;
    if !metadata.is_file() || metadata.len() > MAX_FILE {
        return Err(LaunchError::usage(
            "scaffold input must be a bounded regular file",
        ));
    }
    let mut contents = String::new();
    fs::File::open(path)
        .map_err(|_| io_error())?
        .take(MAX_FILE + 1)
        .read_to_string(&mut contents)
        .map_err(|_| io_error())?;
    if contents.len() as u64 > MAX_FILE {
        return Err(LaunchError::usage("scaffold input exceeds its size limit"));
    }
    Ok(contents)
}

fn dependencies(args: &Arguments, template: &str) -> Result<String, LaunchError> {
    if args.source.is_some() && args.revision.is_some() {
        return Err(LaunchError::usage(
            "choose --apikit-path or --apikit-rev, not both",
        ));
    }
    let (facade, cli) = if let Some(revision) = &args.revision {
        if revision.len() != 40 || !revision.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(LaunchError::usage("--apikit-rev requires an explicit 40-character Git commit SHA that provides the CLI workflow"));
        }
        let source =
            format!("git = \"https://github.com/ugur-murat-alt/ApiKit.git\", rev = \"{revision}\"");
        (source.clone(), source)
    } else if let Some(root) = &args.source {
        let root = safe_absolute(root)?;
        if !root.join("crates/apikit/Cargo.toml").is_file()
            || !root.join("crates/apikit-cli/Cargo.toml").is_file()
        {
            return Err(LaunchError::usage("APIKit source checkout unavailable; provide --apikit-path REPO or --apikit-rev COMMIT"));
        }
        let path = |suffix: &str| -> Result<String, LaunchError> {
            let absolute = root.join(suffix);
            let value = absolute
                .to_str()
                .ok_or_else(|| LaunchError::usage("dependency paths must be UTF-8"))?;
            Ok(format!(
                "path = {}",
                serde_json::to_string(value).map_err(|_| io_error())?
            ))
        };
        (path("crates/apikit")?, path("crates/apikit-cli")?)
    } else {
        let version = "version = \"1.0.0-beta\"".to_owned();
        (version.clone(), version)
    };
    let facade_features = match template {
        "sql" => ", features = [\"sqlite\"]",
        "enterprise" => ", features = [\"sqlite\", \"auth-api-key\"]",
        _ => "",
    };
    let cli_features = if template == "minimal" {
        ""
    } else {
        ", features = [\"migrate-sqlite\"]"
    };
    Ok(format!("apikit = {{ package = \"apikit-rs\", {facade}{facade_features} }}\napikit-cli = {{ package = \"apikit-rs-cli\", {cli}{cli_features} }}\nserde_json = \"1\"\ntokio = {{ version = \"1\", features = [\"macros\", \"rt-multi-thread\"] }}\n"))
}

fn create_project(args: &Arguments) -> Result<Value, LaunchError> {
    let template = args.template.as_deref().unwrap_or("minimal");
    let main = match template {
        "minimal" => MINIMAL_MAIN,
        "sql" => SQL_MAIN,
        "enterprise" => ENTERPRISE_MAIN,
        _ => {
            return Err(LaunchError::usage(
                "--template must be minimal, sql or enterprise",
            ))
        }
    };
    let root = safe_absolute(args.path.as_deref().unwrap_or(Path::new(&args.name)))?;
    if root.exists() {
        return Err(LaunchError::usage(
            "project destination already exists; new never overwrites a directory",
        ));
    }
    if !root.parent().is_some_and(Path::is_dir) {
        return Err(LaunchError::usage(
            "project parent directory must already exist",
        ));
    }
    let deps = dependencies(args, template)?;
    let mut state = Project {
        scaffold_version: 1,
        template: template.into(),
        modules: vec!["hello".into()],
        endpoints: vec![GeneratedEndpoint {
            method: "GET".into(),
            route: "/v1/hello".into(),
        }],
    };
    let render = |text: &str| text.replace("{{project_name}}", &args.name);
    let mut changes = vec![
        Change::new("Cargo.toml", format!("[package]\nname = \"{}\"\nversion = \"0.1.0\"\nedition = \"2021\"\nrust-version = \"1.95.0\"\npublish = false\n\n[workspace]\n\n[dependencies]\n{deps}", args.name)),
        Change::new(".gitignore", "/target/\n.env\n*.db\n*.db-shm\n*.db-wal\n.apikit-scaffold.lock\n"),
        Change::new("src/main.rs", render(main)),
        Change::new("src/modules/mod.rs", MODULES),
        Change::new("src/modules/hello/mod.rs", HELLO),
        Change::new("README.md", readme(&args.name, template)),
        Change::new("AGENTS.md", render(AGENT_GUIDE)),
    ];
    if template != "minimal" {
        changes.extend([
            Change::new("src/database.rs", DATABASE),
            Change::new("migrations/1_create.sql", MIGRATION),
            Change::new("apikit.migrations.json", MIGRATION_CONFIG),
        ]);
        state.endpoints.push(GeneratedEndpoint {
            method: "GET".into(),
            route: "/v1/database".into(),
        });
    }
    if template == "enterprise" {
        changes.push(Change::new("src/authentication.rs", render(AUTHENTICATION)));
        state.endpoints.push(GeneratedEndpoint {
            method: "GET".into(),
            route: "/v1/private".into(),
        });
    }
    changes.push(Change::new(STATE_FILE, encode_state(&state)?));
    if !args.dry_run {
        fs::create_dir(&root).map_err(|_| io_error())?;
        if let Err(error) = apply(&root, &changes) {
            let _ = fs::remove_dir(&root);
            return Err(error);
        }
    }
    Ok(report(args, &root, &changes, template))
}

fn readme(name: &str, template: &str) -> String {
    let mut content = format!("# {name}\n\nGenerated APIKit {template} project. Requires Rust 1.95.0 or newer and the `apikit` launcher.\nDependencies are explicit local paths or one reviewed immutable Git revision; packages are not published to crates.io.\n\n```sh\napikit build\napikit build --locked\napikit discover --section endpoints,tests --json\napikit discover --section guides,features --json\napikit check --json\napikit routes --json\napikit test GET /v1/hello --assert-json '/message=\"Hello from APIKit\"' --json\napikit dev\n```\n\nThe first build creates Cargo.lock; commit it and use --locked for reproducible builds.\nThe application embeds the same APIKit router, fixture runner and report contract.\nAGENTS.md contains the source-version-aware development and verification flow.\nOptional module guides and related feature choices come from `discover --section guides --json`; features are never enabled automatically.\nThe `/v1/hello` route is public. Tests do not bypass application middleware.\n\n```sh\napikit add module orders\napikit generate endpoint list --module orders --method GET --route /v1/orders --access public\n```\n\nThe generated endpoint is registered and deliberately returns HTTP 501 until you implement it.\nIts declared success remains 200, so a scaffold cannot pretend business behavior has passed.\nAuthenticated endpoints require a configured verifier. Write tests require explicit CLI opt-in\nand genuine isolated resources selected by the application.\nGenerator markers and `.apikit-project.json` belong to the scaffold tool; handwritten domain code stays yours.\nNo existing file is silently replaced; --dry-run reports the planned files.\n");
    if template != "minimal" {
        content.push_str("\n## SQL and migrations\n\nThe sample `/v1/database` route executes SELECT 1 through APIKit's bounded native SQLx helper.\nEvery test case owns a fresh in-memory SQLite resource. There is no automatic schema migration.\nThe separate migration target is a local SQLite file you explicitly select through DATABASE_URL.\nReplacing the sample resource with shared/persistent storage requires removing the isolation attestation.\n\n```sh\n# Set DATABASE_URL to a reviewed local SQLite URL, for example sqlite://development.db.\napikit migrate --config apikit.migrations.json --target local --json\napikit migrate --config apikit.migrations.json --target local --apply --allow-write --confirm-target local --json\napikit migrate --config apikit.migrations.json --target local --status --json\n```\n\nThe generated application enables the `migrate-sqlite` feature; the launcher delegates to that embedded command.\nPlanning does not connect; apply requires explicit target acknowledgement. Never point development tests at production.\n");
    }
    if template == "enterprise" {
        content.push_str("\n## Authentication\n\n`/v1/private` uses the existing API-key authenticator and EnvironmentSecretProvider.\nThere is no default key or authentication bypass. Set APIKIT_API_KEY to a securely generated\nhigh-entropy value of at least 32 printable characters before the authorized fixture runs.\nThe fixed service identity and tenant are operator-owned examples; replace them with your service mapping.\nMissing/invalid credentials fail closed. Do not commit a key to source or pass it as a literal argument.\n\n```sh\napikit test --case private.unauthenticated --json\napikit test --case private.authorized --json\napikit test --all --json\n```\n\nThe full suite fails preflight when the key is unavailable; this is intentional.\nPer-case source fixtures include successful auth and missing-credential rejection.\n");
    } else {
        content.push_str("\nRun `apikit test --all --json` for the registered examples.\n");
    }
    content
}

fn encode_state(state: &Project) -> Result<String, LaunchError> {
    serde_json::to_string_pretty(state)
        .map(|value| value + "\n")
        .map_err(|_| io_error())
}

fn replace_marker(contents: &str, marker: &str, addition: &str) -> Result<String, LaunchError> {
    if contents.matches(marker).count() != 1 {
        return Err(LaunchError::usage("generated registration markers are missing or ambiguous; restore them before extending the project"));
    }
    Ok(contents.replacen(marker, &format!("{addition}{marker}"), 1))
}

fn valid_route(route: &str) -> bool {
    if route == "/" {
        return true;
    }
    if !route.starts_with('/')
        || route.ends_with('/')
        || route.len() > 512
        || route.contains("//")
        || matches!(route, "/health/live" | "/health/ready")
    {
        return false;
    }
    let mut captures = BTreeSet::new();
    route[1..].split('/').all(|segment| {
        if let Some(parameter) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            valid_name(parameter, false) && captures.insert(parameter)
        } else {
            !segment.is_empty()
                && segment
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
        }
    })
}

fn route_shape(route: &str) -> String {
    route
        .split('/')
        .map(|part| if part.starts_with('{') { "{}" } else { part })
        .collect::<Vec<_>>()
        .join("/")
}

fn extend_project(args: &Arguments) -> Result<Value, LaunchError> {
    let root = safe_absolute(args.path.as_deref().unwrap_or(Path::new(".")))?;
    let _lock = if args.dry_run {
        None
    } else {
        Some(Lock::acquire(&root)?)
    };
    let state_text = read_file(&root.join(STATE_FILE))?;
    let mut state: Project = serde_json::from_str(&state_text)
        .map_err(|_| LaunchError::usage("not a recognized APIKit scaffold project"))?;
    if state.scaffold_version != 1
        || state.modules.len() > 1024
        || state.endpoints.len() > 8192
        || state.modules.iter().any(|name| !valid_name(name, false))
    {
        return Err(LaunchError::usage(
            "unsupported or invalid scaffold project manifest",
        ));
    }
    let mut changes = Vec::new();
    if args.kind.as_deref() == Some("module") {
        if state.modules.len() >= 1024 {
            return Err(LaunchError::usage(
                "scaffold module count exceeds its limit",
            ));
        }
        if state.modules.contains(&args.name)
            || safe_absolute(&root.join(format!("src/modules/{}", args.name)))?.exists()
        {
            return Err(LaunchError::usage("module already exists"));
        }
        let registry_path = Path::new("src/modules/mod.rs");
        let registry = read_file(&root.join(registry_path))?;
        let new_registry = replace_marker(
            &registry,
            "// apikit:module-declarations",
            &format!("mod {};\n", args.name),
        )?;
        let new_registry = replace_marker(
            &new_registry,
            "    // apikit:module-registration",
            &format!("    let api = {}::register(api);\n", args.name),
        )?;
        let module = "use apikit::Api;\n\n// apikit:endpoint-declarations\n\npub fn register(api: Api) -> Api {\n    // apikit:endpoint-registration\n    api\n}\n";
        changes.push(Change::new(
            format!("src/modules/{}/mod.rs", args.name),
            module,
        ));
        changes.push(Change {
            path: registry_path.into(),
            original: Some(registry),
            content: new_registry,
        });
        state.modules.push(args.name.clone());
    } else {
        if state.endpoints.len() >= 8192 {
            return Err(LaunchError::usage(
                "scaffold endpoint count exceeds its limit",
            ));
        }
        let module = args
            .module
            .as_deref()
            .filter(|module| valid_name(module, false))
            .ok_or_else(|| LaunchError::usage("generate endpoint requires --module NAME"))?;
        if !state.modules.iter().any(|existing| existing == module) {
            return Err(LaunchError::usage(
                "module is not registered; run add module first",
            ));
        }
        let method = args
            .method
            .as_deref()
            .filter(|method| matches!(*method, "GET" | "POST" | "PUT" | "PATCH" | "DELETE"))
            .ok_or_else(|| {
                LaunchError::usage("generate endpoint requires --method GET|POST|PUT|PATCH|DELETE")
            })?;
        let route = args.route.as_deref().filter(|route| valid_route(route)).ok_or_else(|| LaunchError::usage("generate endpoint requires --route with a valid origin path; built-in health paths are reserved"))?;
        let access = match args.access.as_deref() {
            Some("public") => "Public",
            Some("authenticated") => "Authenticated",
            _ => {
                return Err(LaunchError::usage(
                    "generate endpoint requires explicit --access public|authenticated",
                ))
            }
        };
        let shape = route_shape(route);
        if state
            .endpoints
            .iter()
            .any(|endpoint| endpoint.route != route && route_shape(&endpoint.route) == shape)
        {
            return Err(LaunchError::usage("route captures conflict with an existing route shape; preserve capture names across methods"));
        }
        if state
            .endpoints
            .iter()
            .any(|endpoint| endpoint.method == method && endpoint.route == route)
        {
            return Err(LaunchError::usage(
                "method and route are already registered by the scaffold",
            ));
        }
        let variant = match method {
            "GET" => "Get",
            "POST" => "Post",
            "PUT" => "Put",
            "PATCH" => "Patch",
            _ => "Delete",
        };
        let endpoint = format!("use apikit::prelude::*;\n\npub fn register(api: Api) -> Api {{\n    api.route(\n        Endpoint::new(HttpMethod::{variant}, \"{route}\", Access::{access}, 200),\n        handle,\n    )\n}}\n\nasync fn handle() -> ApiResult<Json<serde_json::Value>> {{\n    // Implement the domain operation and its positive/negative fixtures.\n    // Keep this explicit error until real behavior exists.\n    Err(ApiError::new(\n        StatusCode::NOT_IMPLEMENTED,\n        \"not_implemented\",\n        \"Endpoint is not implemented.\",\n    ))\n}}\n");
        let registry_path = PathBuf::from(format!("src/modules/{module}/mod.rs"));
        let registry = read_file(&root.join(&registry_path))?;
        let new_registry = replace_marker(
            &registry,
            "// apikit:endpoint-declarations",
            &format!("mod {};\n", args.name),
        )?;
        let new_registry = replace_marker(
            &new_registry,
            "    // apikit:endpoint-registration",
            &format!("    let api = {}::register(api);\n", args.name),
        )?;
        changes.push(Change::new(
            format!("src/modules/{module}/{}.rs", args.name),
            endpoint,
        ));
        changes.push(Change {
            path: registry_path,
            original: Some(registry),
            content: new_registry,
        });
        state.endpoints.push(GeneratedEndpoint {
            method: method.into(),
            route: route.into(),
        });
    }
    changes.push(Change {
        path: STATE_FILE.into(),
        original: Some(state_text),
        content: encode_state(&state)?,
    });
    preflight(&root, &changes)?;
    if !args.dry_run {
        apply(&root, &changes)?;
    }
    Ok(report(args, &root, &changes, &state.template))
}

struct Lock(PathBuf);
impl Lock {
    fn acquire(root: &Path) -> Result<Self, LaunchError> {
        let path = safe_absolute(&root.join(".apikit-scaffold.lock"))?;
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|_| {
                LaunchError::runtime(
                    "scaffold_busy",
                    "could not acquire scaffold lock; another generator may be running",
                )
            })?;
        Ok(Self(path))
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn preflight(root: &Path, changes: &[Change]) -> Result<(), LaunchError> {
    for change in changes {
        let path = safe_absolute(&root.join(&change.path))?;
        if let Some(original) = &change.original {
            if read_file(&path)? != *original {
                return Err(LaunchError::runtime(
                    "scaffold_changed",
                    "a registration file changed; rerun the generator",
                ));
            }
        } else if path.exists() {
            return Err(LaunchError::usage(
                "generated file already exists; no files were overwritten",
            ));
        }
    }
    Ok(())
}

fn make_parents(root: &Path, path: &Path, created: &mut Vec<PathBuf>) -> Result<(), LaunchError> {
    let relative = path.strip_prefix(root).map_err(|_| io_error())?;
    let mut current = root.to_owned();
    for component in relative.parent().into_iter().flat_map(Path::components) {
        current.push(component);
        if !current.exists() {
            fs::create_dir(&current).map_err(|_| io_error())?;
            created.push(current.clone());
        }
    }
    Ok(())
}

fn apply(root: &Path, changes: &[Change]) -> Result<(), LaunchError> {
    preflight(root, changes)?;
    let mut directories = Vec::new();
    let mut completed: Vec<&Change> = Vec::new();
    let outcome = (|| {
        for change in changes {
            let path = safe_absolute(&root.join(&change.path))?;
            make_parents(root, &path, &mut directories)?;
            if let Some(original) = &change.original {
                if read_file(&path)? != *original {
                    return Err(LaunchError::runtime(
                        "scaffold_changed",
                        "a registration file changed; rerun the generator",
                    ));
                }
                // The scaffold lock serializes generators; the final comparison
                // preserves ordinary edits made before each replacement.
                let temporary = path.with_extension("apikit-tmp");
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&temporary)
                    .map_err(|_| io_error())?;
                if file.write_all(change.content.as_bytes()).is_err() || file.sync_all().is_err() {
                    drop(file);
                    let _ = fs::remove_file(&temporary);
                    return Err(io_error());
                }
                drop(file);
                if fs::rename(&temporary, &path).is_err() {
                    let _ = fs::remove_file(&temporary);
                    return Err(io_error());
                }
            } else {
                let mut file = OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(&path)
                    .map_err(|_| io_error())?;
                if file.write_all(change.content.as_bytes()).is_err() {
                    drop(file);
                    let _ = fs::remove_file(path);
                    return Err(io_error());
                }
            }
            completed.push(change);
        }
        Ok(())
    })();
    if outcome.is_err() {
        for change in completed.iter().rev() {
            let path = root.join(&change.path);
            // Never roll back over a later unrelated user edit.
            if read_file(&path).ok().as_deref() == Some(change.content.as_str()) {
                if let Some(original) = &change.original {
                    let _ = fs::write(&path, original);
                } else {
                    let _ = fs::remove_file(&path);
                }
            }
        }
        for directory in directories.iter().rev() {
            let _ = fs::remove_dir(directory);
        }
    }
    outcome
}

fn report(args: &Arguments, root: &Path, changes: &[Change], template: &str) -> Value {
    json!({
        "report_version": 1, "command": args.command, "ok": true, "exit_code": 0,
        "scaffold_version": 1, "kind": args.kind.as_deref().unwrap_or("project"),
        "template": template, "name": args.name, "path": root,
        "dry_run": args.dry_run, "written": !args.dry_run,
        "files": changes.iter().map(|change| &change.path).collect::<Vec<_>>(),
        "next": if args.command == "generate" { "Implement the HTTP 501 handler, then run check and test with real fixtures." } else { "Run apikit build; commit Cargo.lock, then use apikit build --locked." }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "apikit-scaffold-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn project(&self, template: &str) -> PathBuf {
            let path = self.0.join("sample");
            let args = vec![
                "new".into(),
                "sample".into(),
                "--template".into(),
                template.into(),
                "--path".into(),
                path.clone().into_os_string(),
            ];
            run(&args).unwrap();
            path
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn args(words: &[&str], path: &Path) -> Vec<OsString> {
        let mut values: Vec<_> = words.iter().map(OsString::from).collect();
        values.extend(["--path".into(), path.as_os_str().to_owned()]);
        values
    }

    #[test]
    fn templates_are_explicit_about_resources_auth_and_dependencies() {
        for template in ["minimal", "sql", "enterprise"] {
            let temporary = Temp::new();
            let root = temporary.project(template);
            let manifest = read_file(&root.join("Cargo.toml")).unwrap();
            assert!(manifest.contains("[workspace]") && manifest.contains("publish = false"));
            assert!(
                manifest.contains("apikit = { package = \"apikit-rs\", version = \"1.0.0-beta\"")
            );
            assert!(manifest
                .contains("apikit-cli = { package = \"apikit-rs-cli\", version = \"1.0.0-beta\""));
            let main = read_file(&root.join("src/main.rs")).unwrap();
            assert!(main.contains("run_with_factory"));
            if template == "minimal" {
                assert!(
                    !manifest.contains("sqlite")
                        && !main.contains("isolated_test_environment(true)")
                );
            } else {
                assert!(
                    main.contains("Sqlite::in_memory")
                        && root.join("migrations/1_create.sql").is_file()
                );
            }
            if template == "enterprise" {
                let auth = read_file(&root.join("src/authentication.rs")).unwrap();
                assert!(
                    main.contains("EnvironmentSecretProvider")
                        && main.contains("Infrastructure::new")
                        && auth.contains("Access::Authenticated")
                );
            }
        }
    }

    #[test]
    fn extension_registers_modules_and_endpoints_without_fake_business_success() {
        let temporary = Temp::new();
        let root = temporary.project("minimal");
        run(&args(&["add", "module", "orders"], &root)).unwrap();
        run(&args(
            &[
                "generate",
                "endpoint",
                "list",
                "--module",
                "orders",
                "--method",
                "GET",
                "--route",
                "/v1/orders",
                "--access",
                "public",
            ],
            &root,
        ))
        .unwrap();
        assert!(read_file(&root.join("src/modules/mod.rs"))
            .unwrap()
            .contains("let api = orders::register(api);"));
        assert!(read_file(&root.join("src/modules/orders/mod.rs"))
            .unwrap()
            .contains("let api = list::register(api);"));
        let endpoint = read_file(&root.join("src/modules/orders/list.rs")).unwrap();
        assert!(endpoint.contains("NOT_IMPLEMENTED") && endpoint.contains("Access::Public, 200"));
        let before = read_file(&root.join(STATE_FILE)).unwrap();
        assert!(run(&args(
            &[
                "generate",
                "endpoint",
                "duplicate",
                "--module",
                "orders",
                "--method",
                "GET",
                "--route",
                "/v1/orders",
                "--access",
                "public"
            ],
            &root
        ))
        .is_err());
        assert_eq!(before, read_file(&root.join(STATE_FILE)).unwrap());
        assert!(!root.join("src/modules/orders/duplicate.rs").exists());
    }

    #[test]
    fn invalid_names_paths_and_implicit_access_do_not_write() {
        let temporary = Temp::new();
        let root = temporary.project("minimal");
        for name in [
            "../escape",
            "mod",
            "con",
            "lpt1",
            "orders.rs",
            "UpperCase",
            "x;bad",
        ] {
            assert!(run(&args(&["add", "module", name], &root)).is_err());
        }
        assert!(run(&args(
            &[
                "generate", "endpoint", "list", "--module", "hello", "--method", "GET", "--route",
                "/new"
            ],
            &root
        ))
        .is_err());
        assert!(!root.join("src/modules/hello/list.rs").exists());
        assert!(!valid_route("/a\";panic!()"));
        assert!(!valid_route("/health/live"));
        assert_eq!(route_shape("/orders/{id}"), route_shape("/orders/{other}"));
    }

    #[test]
    fn collision_and_missing_markers_preserve_existing_files() {
        let temporary = Temp::new();
        let root = temporary.project("minimal");
        let target = root.join("src/modules/hello/custom.rs");
        fs::write(&target, "user content").unwrap();
        let state = read_file(&root.join(STATE_FILE)).unwrap();
        assert!(run(&args(
            &[
                "generate", "endpoint", "custom", "--module", "hello", "--method", "GET",
                "--route", "/custom", "--access", "public"
            ],
            &root
        ))
        .is_err());
        assert_eq!(read_file(&target).unwrap(), "user content");
        assert_eq!(read_file(&root.join(STATE_FILE)).unwrap(), state);
        fs::write(root.join("src/modules/mod.rs"), "user code").unwrap();
        assert!(run(&args(&["add", "module", "orders"], &root)).is_err());
        assert!(!root.join("src/modules/orders").exists());
        assert!(run(&args(&["new", "sample"], &root)).is_err());
    }

    #[test]
    fn route_patterns_and_cross_method_capture_conflicts_fail_before_writes() {
        let temporary = Temp::new();
        let root = temporary.project("minimal");
        run(&args(
            &[
                "generate",
                "endpoint",
                "get_item",
                "--module",
                "hello",
                "--method",
                "GET",
                "--route",
                "/items/{id}",
                "--access",
                "public",
            ],
            &root,
        ))
        .unwrap();
        let state = read_file(&root.join(STATE_FILE)).unwrap();
        let registry = read_file(&root.join("src/modules/hello/mod.rs")).unwrap();
        for (name, method, route) in [
            ("duplicate_capture", "GET", "/items/{id}/{id}"),
            ("changed_capture", "POST", "/items/{name}"),
            ("trailing_slash", "GET", "/items/"),
            ("empty_capture", "GET", "/items/{}"),
            ("catch_all", "GET", "/items/{*rest}"),
            ("empty_segment", "GET", "/items//extra"),
        ] {
            assert!(run(&args(
                &[
                    "generate", "endpoint", name, "--module", "hello", "--method", method,
                    "--route", route, "--access", "public"
                ],
                &root
            ))
            .is_err());
            assert!(!root.join(format!("src/modules/hello/{name}.rs")).exists());
            assert_eq!(read_file(&root.join(STATE_FILE)).unwrap(), state);
            assert_eq!(
                read_file(&root.join("src/modules/hello/mod.rs")).unwrap(),
                registry
            );
        }
        // The same path with the same capture names remains valid across methods.
        run(&args(
            &[
                "generate",
                "endpoint",
                "update_item",
                "--module",
                "hello",
                "--method",
                "POST",
                "--route",
                "/items/{id}",
                "--access",
                "public",
            ],
            &root,
        ))
        .unwrap();
        assert!(root.join("src/modules/hello/update_item.rs").is_file());
        assert!(valid_route("/"));
    }

    #[test]
    fn dry_run_and_pinned_source_are_deterministic_and_write_nothing() {
        let temporary = Temp::new();
        let target = temporary.0.join("planned");
        let result = run(&args(
            &[
                "new",
                "planned",
                "--dry-run",
                "--apikit-rev",
                "0123456789012345678901234567890123456789",
            ],
            &target,
        ))
        .unwrap();
        assert_eq!(result["written"], false);
        assert!(!target.exists());
        assert!(run(&args(&["new", "planned", "--apikit-rev", "main"], &target)).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_redirect_generation() {
        let temporary = Temp::new();
        let root = temporary.project("minimal");
        let outside = temporary.0.join("outside");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("src/modules/redirect")).unwrap();
        assert!(run(&args(&["add", "module", "redirect"], &root)).is_err());
        assert!(!outside.join("mod.rs").exists());
    }
}

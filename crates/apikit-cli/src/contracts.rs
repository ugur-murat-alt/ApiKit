//! Local contract artifacts and adapters to existing OpenAPI tools.
//!
//! The live route registry supplies every candidate document. No resources are
//! started, no spec is fetched, and neither SDK source nor compatibility rules
//! are implemented here. Tool processes are explicitly owned and bounded.

use apikit::Api;
use clap::{Args, Subcommand, ValueEnum};
use serde_json::{json, Value};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Command};

pub const OASDIFF_VERSION: &str = "1.42.0";
pub const GENERATOR_VERSION: &str = "7.20.0";
const MAX_DOCUMENT: usize = 8 * 1024 * 1024;
const MAX_TOOL_OUTPUT: usize = 1024 * 1024;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
/// Where the registry lists the operations a connection offers.
const OPERATIONS: &str = "x-apikit-operations";

#[derive(Args, Debug)]
pub(crate) struct ContractArgs {
    #[command(subcommand)]
    command: ContractCommand,
}

#[derive(Subcommand, Debug)]
enum ContractCommand {
    /// Export a deterministic descriptor set from registered protobuf services.
    #[cfg(feature = "grpc")]
    Protobuf {
        #[arg(long, alias = "output")]
        out: PathBuf,
        #[arg(long)]
        check: bool,
        #[arg(long)]
        json: bool,
    },
    /// Write a deterministic registry snapshot, or compare a committed snapshot.
    Snapshot {
        #[arg(long)]
        output: PathBuf,
        /// Read only: missing, malformed and changed snapshots never pass.
        #[arg(long)]
        check: bool,
        #[arg(long)]
        json: bool,
    },
    /// Compare a local baseline with the registry using pinned oasdiff rules.
    Breaking {
        #[arg(long)]
        baseline: PathBuf,
        /// Read the baseline as this Git revision holds it, for example the tag
        /// of the last release, instead of from the working tree.
        #[arg(long, value_name = "REVISION")]
        revision: Option<String>,
        #[arg(long, default_value = "oasdiff")]
        tool: PathBuf,
        #[arg(long, default_value_t = 60_000)]
        timeout_ms: u64,
        #[arg(long)]
        json: bool,
    },
    /// Write the TypeScript types of the registered operations, and a client
    /// when a connection speaks the built-in message format. No external tool.
    #[cfg(feature = "operations")]
    Typescript {
        #[arg(long)]
        output: PathBuf,
        /// Read only: a missing or outdated file never passes.
        #[arg(long)]
        check: bool,
        /// Leave the client out.
        #[arg(long)]
        types_only: bool,
        #[arg(long)]
        json: bool,
    },
    /// Generate an SDK with pinned OpenAPI Generator into a new directory.
    Sdk {
        #[arg(long, value_enum)]
        language: Language,
        #[arg(long)]
        output: PathBuf,
        #[arg(long, default_value = "openapi-generator-cli")]
        tool: PathBuf,
        #[arg(long, default_value_t = 120_000)]
        timeout_ms: u64,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Language {
    Rust,
    Typescript,
}

#[derive(Debug)]
pub(crate) struct Failure {
    pub exit: u8,
    pub kind: &'static str,
}

impl Failure {
    fn input(kind: &'static str) -> Self {
        Self { exit: 2, kind }
    }
    fn runtime(kind: &'static str) -> Self {
        Self { exit: 3, kind }
    }
}

pub(crate) async fn execute(api: Api, args: ContractArgs) -> u8 {
    let (machine, name) = match &args.command {
        #[cfg(feature = "grpc")]
        ContractCommand::Protobuf { json, .. } => (*json, "contract.protobuf"),
        ContractCommand::Snapshot { json, .. } => (*json, "contract.snapshot"),
        ContractCommand::Breaking { json, .. } => (*json, "contract.breaking"),
        #[cfg(feature = "operations")]
        ContractCommand::Typescript { json, .. } => (*json, "contract.typescript"),
        ContractCommand::Sdk { json, .. } => (*json, "contract.sdk"),
    };
    let document = match api.openapi() {
        Ok(document) => document,
        Err(_) => return crate::fail(machine, name, "invalid application contract", 1),
    };
    let result = match args.command {
        #[cfg(feature = "grpc")]
        ContractCommand::Protobuf { out, check, .. } => protobuf(&api, &out, check),
        ContractCommand::Snapshot { output, check, .. } => snapshot(&document, &output, check),
        ContractCommand::Breaking {
            baseline,
            revision,
            tool,
            timeout_ms,
            ..
        } => match read_baseline(&baseline, revision.as_deref()).await {
            Ok(baseline) => breaking(&document, &baseline, &tool, timeout_ms).await,
            Err(failure) => Err(failure),
        },
        #[cfg(feature = "operations")]
        ContractCommand::Typescript {
            output,
            check,
            types_only,
            ..
        } => match crate::typescript(&api, types_only) {
            Ok(text) => text_artifact(&text, &output, check),
            Err(error) => return crate::fail(machine, name, error, 2),
        },
        ContractCommand::Sdk {
            language,
            output,
            tool,
            timeout_ms,
            ..
        } => sdk(&document, language, &output, &tool, timeout_ms).await,
    };
    match result {
        Ok((exit, report)) => crate::emit(
            machine,
            name,
            exit,
            report,
            if exit == 0 {
                "OK: contract command completed"
            } else {
                "FAILED: contract changed; inspect the JSON report"
            },
        ),
        Err(error) => crate::fail(machine, name, error.kind, error.exit),
    }
}

// FileDescriptorSet contains repeated FileDescriptorProto messages. Keep each
// embedded file as its original Prost-decoded bytes so custom protobuf options
// unknown to prost-types survive export exactly; no wire codec is implemented.
#[cfg(feature = "grpc")]
#[derive(Clone, PartialEq, prost::Message)]
struct DescriptorArtifact {
    #[prost(bytes = "vec", repeated, tag = "1")]
    files: Vec<Vec<u8>>,
}

#[cfg(feature = "grpc")]
fn merged_protobuf(sets: &[Vec<u8>]) -> Result<(Vec<u8>, usize), Failure> {
    use prost::Message;
    let mut files = BTreeMap::<String, Vec<u8>>::new();
    let mut symbols = std::collections::BTreeSet::new();
    let mut total = 0usize;
    for bytes in sets {
        total = total.saturating_add(bytes.len());
        if total > MAX_DOCUMENT {
            return Err(Failure::input("protobuf_descriptor_limit"));
        }
        let set = DescriptorArtifact::decode(bytes.as_slice())
            .map_err(|_| Failure::input("invalid_protobuf_descriptor"))?;
        for raw in set.files {
            let file = prost_types::FileDescriptorProto::decode(raw.as_slice())
                .map_err(|_| Failure::input("invalid_protobuf_descriptor"))?;
            let name = file
                .name
                .as_deref()
                .filter(|name| !name.is_empty() && name.len() <= 1024)
                .ok_or_else(|| Failure::input("protobuf_file_name_required"))?;
            if let Some(previous) = files.get(name) {
                if previous != &raw {
                    return Err(Failure::input("protobuf_file_conflict"));
                }
                continue;
            }
            if files.len() >= 4096 {
                return Err(Failure::input("protobuf_file_limit"));
            }
            let package = file.package.as_deref().unwrap_or("");
            for message in &file.message_type {
                protobuf_message_symbols(package, message, &mut symbols, 0)?;
            }
            for name in file
                .enum_type
                .iter()
                .filter_map(|value| value.name.as_deref())
                .chain(
                    file.service
                        .iter()
                        .filter_map(|value| value.name.as_deref()),
                )
            {
                protobuf_symbol(package, name, &mut symbols)?;
            }
            files.insert(name.to_owned(), raw);
        }
    }
    if files.is_empty() {
        return Err(Failure::input("no_registered_protobuf_descriptors"));
    }
    for raw in files.values() {
        let file = prost_types::FileDescriptorProto::decode(raw.as_slice())
            .map_err(|_| Failure::input("invalid_protobuf_descriptor"))?;
        if file
            .dependency
            .iter()
            .any(|dependency| !files.contains_key(dependency))
        {
            return Err(Failure::input("protobuf_import_missing"));
        }
    }
    let count = files.len();
    let artifact = DescriptorArtifact {
        files: files.into_values().collect(),
    }
    .encode_to_vec();
    Ok((artifact, count))
}

#[cfg(feature = "grpc")]
fn protobuf_symbol(
    parent: &str,
    name: &str,
    symbols: &mut std::collections::BTreeSet<String>,
) -> Result<String, Failure> {
    if name.is_empty()
        || name.len() > 256
        || !name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
    {
        return Err(Failure::input("invalid_protobuf_symbol"));
    }
    let full = if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}.{name}")
    };
    if symbols.len() >= 65_536 || !symbols.insert(full.clone()) {
        return Err(Failure::input("protobuf_symbol_conflict"));
    }
    Ok(full)
}

#[cfg(feature = "grpc")]
fn protobuf_message_symbols(
    parent: &str,
    message: &prost_types::DescriptorProto,
    symbols: &mut std::collections::BTreeSet<String>,
    depth: usize,
) -> Result<(), Failure> {
    if depth > 64 {
        return Err(Failure::input("protobuf_nesting_limit"));
    }
    let name = protobuf_symbol(parent, message.name.as_deref().unwrap_or(""), symbols)?;
    for nested in &message.nested_type {
        protobuf_message_symbols(&name, nested, symbols, depth + 1)?;
    }
    for nested in &message.enum_type {
        protobuf_symbol(&name, nested.name.as_deref().unwrap_or(""), symbols)?;
    }
    Ok(())
}

#[cfg(feature = "grpc")]
fn protobuf(api: &Api, output: &Path, check: bool) -> Result<(u8, Value), Failure> {
    protobuf_snapshot(&api.protobuf_descriptor_sets(), output, check)
}

#[cfg(feature = "grpc")]
fn protobuf_snapshot(sets: &[Vec<u8>], output: &Path, check: bool) -> Result<(u8, Value), Failure> {
    let (bytes, files) = merged_protobuf(sets)?;
    if check {
        let file =
            fs::File::open(output).map_err(|_| Failure::input("protobuf_snapshot_not_readable"))?;
        if !file
            .metadata()
            .map_err(|_| Failure::input("protobuf_snapshot_not_readable"))?
            .is_file()
        {
            return Err(Failure::input("protobuf_snapshot_not_a_file"));
        }
        let mut previous = Vec::new();
        file.take(MAX_DOCUMENT as u64 + 1)
            .read_to_end(&mut previous)
            .map_err(|_| Failure::input("protobuf_snapshot_not_readable"))?;
        let (previous, _) = merged_protobuf(&[previous])?;
        let unchanged = previous == bytes;
        return Ok((
            u8::from(!unchanged),
            json!({"format":"protobuf_file_descriptor_set","mode":"check","unchanged":unchanged,"files":files,"bytes":bytes.len(),"compatibility_checked":false}),
        ));
    }
    if fs::symlink_metadata(output).is_ok_and(|meta| !meta.is_file()) {
        return Err(Failure::input(
            "protobuf_snapshot_target_must_be_a_regular_file",
        ));
    }
    let temporary = Temporary::new(parent(output))?;
    let pending = temporary.path.join("descriptor.bin");
    write_new(&pending, &bytes)?;
    fs::rename(pending, output)
        .map_err(|_| Failure::runtime("protobuf_snapshot_replace_failed"))?;
    Ok((
        0,
        json!({"format":"protobuf_file_descriptor_set","mode":"write","files":files,"bytes":bytes.len(),"compatibility_checked":false}),
    ))
}

pub(crate) fn sorted(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let ordered: BTreeMap<_, _> =
                object.iter().map(|(k, v)| (k.clone(), sorted(v))).collect();
            Value::Object(ordered.into_iter().collect())
        }
        Value::Array(array) => Value::Array(array.iter().map(sorted).collect()),
        _ => value.clone(),
    }
}

pub(crate) fn canonical(document: &Value) -> Result<Vec<u8>, Failure> {
    let mut bytes = serde_json::to_vec_pretty(&sorted(document))
        .map_err(|_| Failure::input("invalid_document"))?;
    bytes.push(b'\n');
    if bytes.len() > MAX_DOCUMENT {
        return Err(Failure::input("document_too_large"));
    }
    Ok(bytes)
}

pub(crate) fn read_document(path: &Path) -> Result<Value, Failure> {
    let file = fs::File::open(path).map_err(|_| Failure::input("snapshot_not_readable"))?;
    if !file
        .metadata()
        .map_err(|_| Failure::input("snapshot_not_readable"))?
        .is_file()
    {
        return Err(Failure::input("snapshot_not_a_file"));
    }
    let mut bytes = Vec::new();
    file.take(MAX_DOCUMENT as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| Failure::input("snapshot_not_readable"))?;
    parse_document(&bytes)
}

fn parse_document(bytes: &[u8]) -> Result<Value, Failure> {
    if bytes.len() > MAX_DOCUMENT {
        return Err(Failure::input("document_too_large"));
    }
    let document: Value =
        serde_json::from_slice(bytes).map_err(|_| Failure::input("snapshot_not_valid_json"))?;
    validate_local_document(&document)?;
    Ok(document)
}

/// A recorded contract from the working tree or, with `revision`, from Git.
pub(crate) async fn read_baseline(path: &Path, revision: Option<&str>) -> Result<Value, Failure> {
    let Some(revision) = revision else {
        return read_document(path);
    };
    let unreadable = || Failure::input("revision_not_readable");
    let directory = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let name = path.file_name().and_then(|name| name.to_str());
    let name = name.ok_or_else(unreadable)?;
    let commit = resolve_revision(directory, revision).await?;
    // "./" is relative to the directory, not to the top of the checkout.
    let output = git(directory, &["show", &format!("{commit}:./{name}")]).await?;
    parse_document(&output.ok_or_else(unreadable)?)
}

/// The commit a tag, branch or other revision names in this checkout.
pub(crate) async fn resolve_revision(directory: &Path, revision: &str) -> Result<String, Failure> {
    let unknown = || Failure::input("revision_not_found");
    // An argument that Git would read as an option is not a revision.
    if revision.is_empty() || revision.starts_with('-') {
        return Err(unknown());
    }
    let revision = format!("{revision}^{{commit}}");
    let output = git(directory, &["rev-parse", "--verify", "--quiet", &revision]).await?;
    let commit = output.map(|bytes| String::from_utf8_lossy(&bytes).trim().to_owned());
    commit
        .filter(|commit| !commit.is_empty())
        .ok_or_else(unknown)
}

/// The newest tag matching `pattern` that is part of the checked history but
/// not on the checked commit itself: that one would be the release under test.
/// `None` only when the whole history is there and holds no such tag.
pub(crate) async fn released_tag(
    directory: &Path,
    pattern: &str,
) -> Result<Option<String>, Failure> {
    let pattern = format!("refs/tags/{pattern}");
    let output = git(
        directory,
        &[
            "for-each-ref",
            "--merged=HEAD",
            "--no-contains=HEAD",
            "--count=1",
            "--sort=-version:refname",
            "--sort=-creatordate",
            "--format=%(refname:strip=2)",
            &pattern,
        ],
    )
    .await?;
    let output = output.ok_or(Failure::input("history_not_readable"))?;
    let tag = String::from_utf8_lossy(&output).trim().to_owned();
    if !tag.is_empty() {
        return Ok(Some(tag));
    }
    let shallow = git(directory, &["rev-parse", "--is-shallow-repository"]).await?;
    if shallow.is_none_or(|answer| answer.trim_ascii() != b"false") {
        return Err(Failure::input("history_shallow"));
    }
    Ok(None)
}

/// The output of a Git command that only reads, or nothing when it refused.
async fn git(directory: &Path, arguments: &[&str]) -> Result<Option<Vec<u8>>, Failure> {
    let mut all: Vec<OsString> = vec!["-C".into(), directory.into()];
    all.extend(arguments.iter().map(Into::into));
    let deadline = tokio::time::Instant::now() + GIT_TIMEOUT;
    let output = limited(Path::new("git"), &all, deadline, MAX_DOCUMENT).await?;
    Ok(output.status.success().then_some(output.stdout))
}

/// Conservative transport boundary for external tools, not an OpenAPI validator.
/// Only local JSON pointers are accepted, including in extension objects.
fn validate_local_document(document: &Value) -> Result<(), Failure> {
    if !document["openapi"]
        .as_str()
        .is_some_and(|v| v.starts_with("3.1.") || v.starts_with("3.0."))
        || !document["paths"].is_object()
        || !document["info"].is_object()
    {
        return Err(Failure::input("expected_openapi_3_document"));
    }
    fn visit(value: &Value, root: &Value) -> bool {
        match value {
            Value::Object(object) => {
                if object.contains_key("$dynamicRef") || object.contains_key("$id") {
                    return false;
                }
                if let Some(reference) = object.get("$ref") {
                    let Some(pointer) = reference.as_str().and_then(|v| v.strip_prefix('#')) else {
                        return false;
                    };
                    if pointer.contains('%') || root.pointer(pointer).is_none() {
                        return false;
                    }
                }
                object.values().all(|child| visit(child, root))
            }
            Value::Array(array) => array.iter().all(|child| visit(child, root)),
            _ => true,
        }
    }
    if !visit(document, document) {
        return Err(Failure::input(
            "external_or_unresolved_references_unsupported",
        ));
    }
    Ok(())
}

fn snapshot(document: &Value, output: &Path, check: bool) -> Result<(u8, Value), Failure> {
    let bytes = canonical(document)?;
    if check {
        let previous = read_document(output)?;
        let unchanged = canonical(&previous)? == bytes;
        return Ok((
            u8::from(!unchanged),
            json!({"mode":"check", "unchanged":unchanged, "bytes":bytes.len()}),
        ));
    }
    replace(output, &bytes)?;
    Ok((0, json!({"mode":"write", "bytes":bytes.len()})))
}

#[cfg(feature = "operations")]
fn text_artifact(text: &str, output: &Path, check: bool) -> Result<(u8, Value), Failure> {
    if check {
        let previous = read_text(output)?;
        let unchanged = previous == text;
        return Ok((
            u8::from(!unchanged),
            json!({"mode":"check", "unchanged":unchanged, "bytes":text.len()}),
        ));
    }
    replace(output, text.as_bytes())?;
    Ok((0, json!({"mode":"write", "bytes":text.len()})))
}

/// A generated file as committed. A checkout may have changed its line ends.
pub(crate) fn read_text(path: &Path) -> Result<String, Failure> {
    let file = fs::File::open(path).map_err(|_| Failure::input("generated_file_not_readable"))?;
    let mut text = String::new();
    file.take(MAX_DOCUMENT as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|_| Failure::input("generated_file_not_readable"))?;
    if text.len() > MAX_DOCUMENT {
        return Err(Failure::input("document_too_large"));
    }
    Ok(text.replace("\r\n", "\n"))
}

/// Overwriting is explicit through the calling command, but symlinks and
/// directories are rejected. Writes through an owned sibling, then replaces
/// atomically on Unix.
pub(crate) fn replace(output: &Path, bytes: &[u8]) -> Result<(), Failure> {
    if fs::symlink_metadata(output).is_ok_and(|meta| !meta.is_file()) {
        return Err(Failure::input("snapshot_target_must_be_a_regular_file"));
    }
    let temporary = Temporary::new(parent(output))?;
    let pending = temporary.path.join("snapshot.json");
    write_new(&pending, bytes)?;
    // Never unlink the old file before the replacement has succeeded.
    fs::rename(pending, output).map_err(|_| Failure::runtime("snapshot_replace_failed"))
}

/// The document as the HTTP-only comparison tool can read it: every operation
/// of a connection becomes a POST below a reserved path, so removing it or
/// changing its input or output is judged by the same rules.
fn comparable(document: &Value) -> Value {
    let mut document = document.clone();
    let Some(Value::Object(operations)) = document
        .as_object_mut()
        .and_then(|document| document.remove(OPERATIONS))
    else {
        return document;
    };
    for (name, mut operation) in operations {
        // Component names allow fewer characters than operation names.
        let mut safe = String::new();
        for byte in name.bytes() {
            if byte.is_ascii_alphanumeric() || b".-".contains(&byte) {
                safe.push(byte.into());
            } else {
                safe.push_str(&format!("_{byte:02x}"));
            }
        }
        let mut item = json!({"responses": {"200": {"description": "OK"}}});
        for side in ["input", "output"] {
            let Some(schema) = operation.get_mut(side).map(Value::take) else {
                continue;
            };
            let component = format!("Operation.{safe}.{side}");
            let to = format!("#/components/schemas/{component}");
            document["components"]["schemas"][&component] = schema;
            let content = json!({"application/json": {"schema": {"$ref": to}}});
            if side == "input" {
                item["requestBody"] = json!({"required": true, "content": content});
            } else {
                item["responses"]["200"]["content"] = content;
            }
        }
        document["paths"][format!("/{OPERATIONS}/{safe}")] = json!({"post": item});
        // Clients that send without waiting rely on the order. Losing it, or
        // sharing it with other operations than before, is a removed path.
        if let Some(lane) = operation.get("in_order").and_then(Value::as_str) {
            let lane: String = lane.bytes().map(|byte| format!("{byte:02x}")).collect();
            document["paths"][format!("/{OPERATIONS}/{safe}/in-order/{lane}")] =
                json!({"get": {"responses": {"200": {"description": "OK"}}}});
        }
        // Clients read events as they read results.
        if let Some(schema) = operation.get_mut("events").map(Value::take) {
            let component = format!("Operation.{safe}.events");
            let to = format!("#/components/schemas/{component}");
            document["components"]["schemas"][&component] = schema;
            document["paths"][format!("/{OPERATIONS}/{safe}/events")] = json!({"get": {
                "responses": {"200": {"description": "OK",
                    "content": {"application/json": {"schema": {"$ref": to}}}}}
            }});
        }
    }
    document
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|_| Failure::runtime("artifact_write_failed"))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|_| Failure::runtime("artifact_write_failed"))
}

struct Temporary {
    path: PathBuf,
}

impl Temporary {
    fn new(parent: &Path) -> Result<Self, Failure> {
        let path = parent.join(format!(".apikit-contract-{}", uuid::Uuid::new_v4()));
        #[cfg(unix)]
        let result = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&path)
        };
        #[cfg(not(unix))]
        let result = fs::create_dir(&path);
        result.map_err(|_| Failure::runtime("artifact_directory_failed"))?;
        Ok(Self { path })
    }
}

impl Drop for Temporary {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct ToolOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
}

fn timeout(value: u64) -> Result<Duration, Failure> {
    if !(1..=600_000).contains(&value) {
        return Err(Failure::input("timeout_ms_must_be_1_to_600000"));
    }
    Ok(Duration::from_millis(value))
}

async fn tool(
    program: &Path,
    arguments: &[OsString],
    deadline: tokio::time::Instant,
) -> Result<ToolOutput, Failure> {
    limited(program, arguments, deadline, MAX_TOOL_OUTPUT).await
}

async fn limited(
    program: &Path,
    arguments: &[OsString],
    deadline: tokio::time::Instant,
    limit: usize,
) -> Result<ToolOutput, Failure> {
    // Preparation and every tool invocation consume the same command budget.
    // In particular, never start the second process after slow file I/O or a
    // version probe has already exhausted it. timeout_at checks only after the
    // child is spawned and can poll an immediately ready result first.
    if tokio::time::Instant::now() >= deadline {
        return Err(Failure::runtime("tool_deadline_exceeded"));
    }
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| Failure::runtime("tool_not_available"))?;
    let stdout = child.stdout.take().expect("piped stdout");
    let stderr = child.stderr.take().expect("piped stderr");
    async fn collect(
        reader: impl tokio::io::AsyncRead + Unpin,
        limit: usize,
    ) -> Result<Vec<u8>, Failure> {
        let mut bytes = Vec::new();
        reader
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| Failure::runtime("tool_output_failed"))?;
        if bytes.len() > limit {
            return Err(Failure::runtime("tool_output_exceeded_limit"));
        }
        Ok(bytes)
    }
    let result = tokio::time::timeout_at(deadline, async {
        tokio::try_join!(
            async {
                child
                    .wait()
                    .await
                    .map_err(|_| Failure::runtime("tool_wait_failed"))
            },
            collect(stdout, limit),
            collect(stderr, limit),
        )
    })
    .await;
    match result {
        Ok(Ok((status, stdout, _stderr))) => {
            complete_tool_output(ToolOutput { status, stdout }, deadline)
        }
        result => {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
            match result {
                Ok(Err(error)) => Err(error),
                _ => Err(Failure::runtime("tool_deadline_exceeded")),
            }
        }
    }
}

fn complete_tool_output(
    output: ToolOutput,
    deadline: tokio::time::Instant,
) -> Result<ToolOutput, Failure> {
    // timeout_at polls its inner future before the timer. A resumed waiter can
    // therefore observe fully ready output only after its absolute budget.
    // The child is already reaped and both pipes consumed at this boundary.
    if tokio::time::Instant::now() >= deadline {
        return Err(Failure::runtime("tool_deadline_exceeded"));
    }
    Ok(output)
}

async fn version(
    program: &Path,
    argument: &str,
    expected: &str,
    deadline: tokio::time::Instant,
) -> Result<(), Failure> {
    let output = tool(program, &[argument.into()], deadline).await?;
    validate_version(&output, expected)
}

fn validate_version(output: &ToolOutput, expected: &str) -> Result<(), Failure> {
    if !output.status.success()
        || !String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .any(|v| v.trim_start_matches('v') == expected)
    {
        return Err(Failure::input("tool_version_mismatch"));
    }
    Ok(())
}

pub(crate) async fn breaking(
    document: &Value,
    baseline: &Value,
    program: &Path,
    timeout_ms: u64,
) -> Result<(u8, Value), Failure> {
    let deadline = tokio::time::Instant::now() + timeout(timeout_ms)?;
    validate_local_document(document)?;
    let temporary = Temporary::new(&std::env::temp_dir())?;
    let previous = temporary.path.join("baseline.json");
    let current = temporary.path.join("candidate.json");
    write_new(&previous, &canonical(&comparable(baseline))?)?;
    write_new(&current, &canonical(&comparable(document))?)?;
    version(program, "--version", OASDIFF_VERSION, deadline).await?;
    let output = tool(
        program,
        &[
            "breaking".into(),
            "--fail-on".into(),
            "ERR".into(),
            "--format".into(),
            "json".into(),
            "--allow-external-refs=false".into(),
            previous.into_os_string(),
            current.into_os_string(),
        ],
        deadline,
    )
    .await?;
    breaking_report(output)
}

fn breaking_report(output: ToolOutput) -> Result<(u8, Value), Failure> {
    let findings: Value = serde_json::from_slice(&output.stdout)
        .map_err(|_| Failure::runtime("invalid_oasdiff_report"))?;
    if !findings.is_array() || !matches!(output.status.code(), Some(0 | 1)) {
        return Err(Failure::runtime("oasdiff_failed"));
    }
    if output.status.code() == Some(1) && findings.as_array().is_some_and(Vec::is_empty) {
        return Err(Failure::runtime("oasdiff_failed_without_findings"));
    }
    let exit = u8::from(!output.status.success());
    Ok((
        exit,
        json!({"tool":"oasdiff", "tool_version":OASDIFF_VERSION, "fail_on":"ERR", "compatible":exit == 0, "findings":findings}),
    ))
}

async fn sdk(
    document: &Value,
    language: Language,
    output: &Path,
    program: &Path,
    timeout_ms: u64,
) -> Result<(u8, Value), Failure> {
    let deadline = tokio::time::Instant::now() + timeout(timeout_ms)?;
    validate_local_document(document)?;
    if fs::symlink_metadata(output).is_ok() {
        return Err(Failure::input("sdk_output_already_exists"));
    }
    let operations: Vec<_> = document["paths"]
        .as_object()
        .into_iter()
        .flat_map(|v| v.values())
        .filter_map(Value::as_object)
        .flat_map(|v| v.iter())
        .filter(|(method, _)| {
            matches!(
                method.as_str(),
                "get" | "post" | "put" | "patch" | "delete" | "head" | "options" | "trace"
            )
        })
        .map(|(_, operation)| operation)
        .collect();
    if operations.is_empty()
        || operations.iter().any(|operation| {
            operation["operationId"]
                .as_str()
                .is_none_or(|id| id.trim().is_empty())
        })
    {
        return Err(Failure::input("sdk_requires_named_operations"));
    }
    if operations.iter().any(|operation| {
        operation.get("x-apikit-byte-stream").is_some()
            || operation
                .pointer("/x-apikit-realtime/encoding")
                .and_then(Value::as_str)
                == Some("opaque-binary")
    }) {
        // The pinned generators do not preserve APIKit's bounded stream
        // ownership/codec contract. Do not generate an apparently accepted
        // buffering client or discard stream operations from its document.
        return Err(Failure::input(
            "sdk_streaming_unsupported_use_native_client",
        ));
    }
    let temporary = Temporary::new(parent(output))?;
    let specification = temporary.path.join("openapi.json");
    let generated = temporary.path.join("sdk");
    write_new(&specification, &canonical(document)?)?;
    version(program, "version", GENERATOR_VERSION, deadline).await?;
    let (generator, properties, marker) = match language {
        Language::Rust => ("rust", "packageName=apikit_client,packageVersion=0.0.0,library=reqwest,hideGenerationTimestamp=true,bestFitInt=true,preferUnsignedInt=true", "Cargo.toml"),
        Language::Typescript => ("typescript-fetch", "npmName=apikit-client,npmVersion=0.0.0,supportsES6=true,hideGenerationTimestamp=true,disallowAdditionalPropertiesIfNotPresent=false", "package.json"),
    };
    let result = tool(
        program,
        &[
            "generate".into(),
            "-i".into(),
            specification.into_os_string(),
            "-g".into(),
            generator.into(),
            "-o".into(),
            generated.clone().into_os_string(),
            "--additional-properties".into(),
            properties.into(),
        ],
        deadline,
    )
    .await?;
    if !result.status.success() || !generated.join(marker).is_file() {
        return Err(Failure::runtime("sdk_generation_failed"));
    }
    let manifest = json!({"artifact_version":1, "generator":"openapi-generator", "generator_version":GENERATOR_VERSION,
        "language":generator, "properties":properties, "operations":operations.len(), "compiled":false, "runtime_tested":false});
    finalize_sdk(
        document,
        &manifest,
        &generated,
        output,
        deadline,
        tokio::time::Instant::now,
    )?;
    Ok((0, manifest))
}

fn finalize_sdk(
    document: &Value,
    manifest: &Value,
    generated: &Path,
    output: &Path,
    deadline: tokio::time::Instant,
    now: impl Fn() -> tokio::time::Instant,
) -> Result<(), Failure> {
    // File preparation and sync_all can consume the rest of the command budget
    // after the native generator has exited. Do not start another phase once
    // that happens. The private clock argument lets regressions reach each real
    // filesystem boundary deterministically, without timing sleeps or fake I/O.
    for (name, value) in [
        ("apikit-generation.json", manifest),
        ("apikit.openapi.json", document),
    ] {
        if now() >= deadline {
            return Err(Failure::runtime("tool_deadline_exceeded"));
        }
        let bytes = canonical(value)?;
        if now() >= deadline {
            return Err(Failure::runtime("tool_deadline_exceeded"));
        }
        write_new(&generated.join(name), &bytes)?;
    }
    if now() >= deadline {
        return Err(Failure::runtime("tool_deadline_exceeded"));
    }
    // Publish only complete generation output. Never overwrite an SDK tree.
    // Synchronous rename cannot be interrupted. A late successful publication
    // is therefore a distinct failed-command outcome with a complete output,
    // not permission to delete a path that another process may already use.
    fs::rename(generated, output).map_err(|_| Failure::runtime("sdk_publish_failed"))?;
    if now() >= deadline {
        return Err(Failure::runtime("sdk_published_after_deadline"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "grpc")]
    fn descriptor(name: &str, message: &str) -> Vec<u8> {
        use prost::Message;
        prost_types::FileDescriptorSet {
            file: vec![prost_types::FileDescriptorProto {
                name: Some(name.into()),
                package: Some("fixture".into()),
                syntax: Some("proto3".into()),
                message_type: vec![prost_types::DescriptorProto {
                    name: Some(message.into()),
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }
        .encode_to_vec()
    }

    #[cfg(feature = "grpc")]
    #[test]
    fn protobuf_merge_is_deterministic_and_rejects_file_symbol_and_import_conflicts() {
        let a = descriptor("a.proto", "A");
        let b = descriptor("b.proto", "B");
        assert_eq!(
            merged_protobuf(&[a.clone(), b.clone()]).unwrap(),
            merged_protobuf(&[b, a.clone()]).unwrap(),
        );
        assert_eq!(merged_protobuf(&[a.clone(), a.clone()]).unwrap().1, 1);
        assert_eq!(
            merged_protobuf(&[a.clone(), descriptor("a.proto", "Different")])
                .unwrap_err()
                .kind,
            "protobuf_file_conflict"
        );
        assert_eq!(
            merged_protobuf(&[a, descriptor("b.proto", "A")])
                .unwrap_err()
                .kind,
            "protobuf_symbol_conflict"
        );
        assert_eq!(
            merged_protobuf(&[]).unwrap_err().kind,
            "no_registered_protobuf_descriptors"
        );
        assert!(merged_protobuf(&[vec![0xff]]).is_err());
        use prost::Message;
        let missing = prost_types::FileDescriptorSet {
            file: vec![prost_types::FileDescriptorProto {
                name: Some("imports.proto".into()),
                dependency: vec!["missing.proto".into()],
                ..Default::default()
            }],
        }
        .encode_to_vec();
        assert_eq!(
            merged_protobuf(&[missing]).unwrap_err().kind,
            "protobuf_import_missing"
        );
    }

    #[cfg(feature = "grpc")]
    #[test]
    fn protobuf_export_preserves_custom_options_unknown_to_prost_types() {
        use prost::Message;
        #[derive(Clone, PartialEq, Message)]
        struct CustomOptions {
            #[prost(string, tag = "50000")]
            private_option: String,
        }
        #[derive(Clone, PartialEq, Message)]
        struct RawFile {
            #[prost(string, tag = "1")]
            name: String,
            #[prost(bytes = "vec", tag = "8")]
            options: Vec<u8>,
        }
        let raw = RawFile {
            name: "custom.proto".into(),
            options: CustomOptions {
                private_option: "retained-custom-option".into(),
            }
            .encode_to_vec(),
        }
        .encode_to_vec();
        let source = DescriptorArtifact {
            files: vec![raw.clone()],
        }
        .encode_to_vec();
        let (exported, count) = merged_protobuf(&[source]).unwrap();
        assert_eq!(count, 1);
        assert_eq!(
            DescriptorArtifact::decode(exported.as_slice())
                .unwrap()
                .files,
            vec![raw]
        );
    }

    #[test]
    fn a_lost_or_changed_order_of_calls_is_a_removed_path() {
        let paths = |lane: Option<&str>| {
            let mut operation = json!({"access": "public", "output": {}});
            if let Some(lane) = lane {
                operation["in_order"] = json!(lane);
            }
            let document = json!({"paths": {}, "components": {"schemas": {}},
                OPERATIONS: {"save": operation}});
            let document = comparable(&document);
            let paths = document["paths"].as_object().unwrap();
            paths.keys().cloned().collect::<Vec<_>>()
        };
        let before = paths(Some("a/b"));
        assert_eq!(before.len(), 2);
        assert!(before[1].ends_with("/save/in-order/612f62"), "{before:?}");
        for after in [None, Some("other")] {
            assert!(!paths(after).contains(&before[1]));
        }
        assert!(paths(None).iter().all(|path| before.contains(path)));
    }

    #[cfg(feature = "grpc")]
    #[test]
    fn protobuf_snapshot_checks_are_read_only_and_drift_is_not_a_compatibility_pass() {
        let directory = Temporary::new(&std::env::temp_dir()).unwrap();
        let output = directory.path.join("contract.bin");
        let baseline = [descriptor("service.proto", "Before")];
        assert_eq!(
            protobuf_snapshot(&baseline, &output, true)
                .unwrap_err()
                .exit,
            2
        );
        assert!(!output.exists());
        assert_eq!(protobuf_snapshot(&baseline, &output, false).unwrap().0, 0);
        let original = fs::read(&output).unwrap();
        let (exit, report) = protobuf_snapshot(&baseline, &output, true).unwrap();
        assert_eq!(exit, 0);
        assert_eq!(report["compatibility_checked"], false);
        let changed = [descriptor("service.proto", "After")];
        assert_eq!(protobuf_snapshot(&changed, &output, true).unwrap().0, 1);
        assert_eq!(fs::read(&output).unwrap(), original);
        fs::write(&output, [0xff]).unwrap();
        assert_eq!(
            protobuf_snapshot(&baseline, &output, true)
                .unwrap_err()
                .exit,
            2
        );
    }

    fn spec() -> Value {
        json!({"openapi":"3.1.0", "info":{"title":"Test", "version":"1.0.0"}, "paths":{
            "/items":{"get":{"operationId":"listItems", "responses":{"200":{"description":"OK"}}}}
        }})
    }

    #[test]
    fn snapshot_checks_are_read_only_and_never_accept_missing_or_invalid_baselines() {
        let directory = Temporary::new(&std::env::temp_dir()).unwrap();
        let path = directory.path.join("snapshot.json");
        assert_eq!(snapshot(&spec(), &path, true).unwrap_err().exit, 2);
        assert!(!path.exists());
        assert_eq!(snapshot(&spec(), &path, false).unwrap().0, 0);
        assert_eq!(snapshot(&spec(), &path, true).unwrap().0, 0);
        let before = fs::read(&path).unwrap();
        let mut changed = spec();
        changed["info"]["version"] = json!("1.0.1");
        assert_eq!(snapshot(&changed, &path, true).unwrap().0, 1);
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::write(&path, "{}").unwrap();
        assert_eq!(snapshot(&spec(), &path, true).unwrap_err().exit, 2);
    }

    #[test]
    fn snapshot_normalizes_object_order_and_whitespace_but_not_schema_arrays() {
        let a: Value = serde_json::from_str(r#"{"b":2,"a":{"z":1,"y":2}}"#).unwrap();
        let b: Value = serde_json::from_str(r#"{ "a": {"y":2,"z":1},"b":2 }"#).unwrap();
        assert_eq!(canonical(&a).unwrap(), canonical(&b).unwrap());
        assert_ne!(
            canonical(&json!([1, 2])).unwrap(),
            canonical(&json!([2, 1])).unwrap()
        );
    }

    #[test]
    fn external_tools_never_receive_external_or_unresolved_schema_references() {
        let mut value = spec();
        for reference in [
            "https://example.test/schema",
            "file:///private",
            "#/missing",
        ] {
            value["components"] = json!({"schemas":{"Item":{"$ref":reference}}});
            assert!(validate_local_document(&value).is_err());
        }
        value["components"] = json!({"schemas":{"Item":{"type":"object"}, "Other":{"$ref":"#/components/schemas/Item"}}});
        assert!(validate_local_document(&value).is_ok());
    }

    #[tokio::test]
    async fn sdk_reports_streaming_unsupported_before_running_the_generator() {
        let directory = Temporary::new(&std::env::temp_dir()).unwrap();
        for language in [Language::Rust, Language::Typescript] {
            for extension in [
                json!({"x-apikit-byte-stream":{"version":1}}),
                json!({"x-apikit-realtime":{"encoding":"opaque-binary"}}),
            ] {
                let mut document = spec();
                document["paths"]["/items"]["get"]
                    .as_object_mut()
                    .unwrap()
                    .extend(extension.as_object().unwrap().clone());
                let output = directory.path.join("stream-sdk");
                let failure = sdk(&document, language, &output, Path::new("absent-tool"), 100)
                    .await
                    .unwrap_err();
                assert_eq!(failure.kind, "sdk_streaming_unsupported_use_native_client");
                assert!(!output.exists());
            }
        }
    }

    #[tokio::test]
    async fn sdk_refuses_existing_output_or_anonymous_routes_before_starting_a_tool() {
        let directory = Temporary::new(&std::env::temp_dir()).unwrap();
        assert_eq!(
            sdk(
                &spec(),
                Language::Rust,
                &directory.path,
                Path::new("absent-tool"),
                100
            )
            .await
            .unwrap_err()
            .kind,
            "sdk_output_already_exists"
        );
        let mut anonymous = spec();
        anonymous["paths"]["/items"]["get"]
            .as_object_mut()
            .unwrap()
            .remove("operationId");
        assert_eq!(
            sdk(
                &anonymous,
                Language::Rust,
                &directory.path.join("out"),
                Path::new("absent-tool"),
                100
            )
            .await
            .unwrap_err()
            .kind,
            "sdk_requires_named_operations"
        );
        assert!(timeout(0).is_err());
        assert!(timeout(600_001).is_err());
    }

    #[test]
    fn sdk_finalization_expiry_never_publishes_staged_files() {
        // Each clock observes actual files written by the production finalizer.
        // Expiry is independent of machine speed and durable-write scheduling.
        for expires_after in [
            None,
            Some("apikit-generation.json"),
            Some("apikit.openapi.json"),
        ] {
            let directory = Temporary::new(&std::env::temp_dir()).unwrap();
            let staging = Temporary::new(&directory.path).unwrap();
            let staged_path = staging.path.clone();
            let generated = staging.path.join("sdk");
            fs::create_dir(&generated).unwrap();
            let output = directory.path.join("out");
            let unrelated = directory.path.join("unrelated");
            fs::write(&unrelated, b"retained").unwrap();
            let start = tokio::time::Instant::now();
            let deadline = start + Duration::from_secs(1);
            let failure = finalize_sdk(
                &spec(),
                &json!({"compiled": false}),
                &generated,
                &output,
                deadline,
                || {
                    if expires_after.is_none_or(|name| generated.join(name).is_file()) {
                        deadline
                    } else {
                        start
                    }
                },
            )
            .unwrap_err();
            assert_eq!(failure.exit, 3);
            assert_eq!(failure.kind, "tool_deadline_exceeded");
            assert!(!output.exists(), "expired staging must not be published");
            if let Some(name) = expires_after {
                assert!(
                    generated.join(name).is_file(),
                    "required write boundary was reached"
                );
            }
            if expires_after != Some("apikit.openapi.json") {
                assert!(!generated.join("apikit.openapi.json").exists());
            }
            drop(staging);
            assert!(!staged_path.exists(), "owned staging must be cleaned");
            assert_eq!(fs::read(&unrelated).unwrap(), b"retained");
        }
    }

    #[test]
    fn sdk_late_publication_is_reported_and_complete_output_is_preserved() {
        for late in [false, true] {
            let directory = Temporary::new(&std::env::temp_dir()).unwrap();
            let staging = Temporary::new(&directory.path).unwrap();
            let staged_path = staging.path.clone();
            let generated = staging.path.join("sdk");
            fs::create_dir(&generated).unwrap();
            fs::write(generated.join("Cargo.toml"), b"generated native marker").unwrap();
            let document = spec();
            let manifest = json!({"compiled": false, "runtime_tested": false});
            let output = directory.path.join("out");
            let start = tokio::time::Instant::now();
            let deadline = start + Duration::from_secs(1);
            let result = finalize_sdk(&document, &manifest, &generated, &output, deadline, || {
                if late && output.exists() {
                    deadline
                } else {
                    start
                }
            });
            if late {
                let failure = result.unwrap_err();
                assert_eq!(failure.exit, 3);
                assert_eq!(failure.kind, "sdk_published_after_deadline");
            } else {
                result.unwrap();
            }
            drop(staging);
            assert!(!staged_path.exists());
            assert_eq!(
                fs::read(output.join("Cargo.toml")).unwrap(),
                b"generated native marker"
            );
            assert_eq!(
                fs::read(output.join("apikit-generation.json")).unwrap(),
                canonical(&manifest).unwrap()
            );
            assert_eq!(
                fs::read(output.join("apikit.openapi.json")).unwrap(),
                canonical(&document).unwrap()
            );
        }
    }

    #[cfg(unix)]
    fn executable(directory: &Temporary, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.path.join("tool");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[cfg(any(unix, windows))]
    fn tool_output(code: u32, stdout: &[u8]) -> ToolOutput {
        #[cfg(unix)]
        let status = {
            use std::os::unix::process::ExitStatusExt;
            ExitStatus::from_raw((code as i32) << 8)
        };
        #[cfg(windows)]
        let status = {
            use std::os::windows::process::ExitStatusExt;
            ExitStatus::from_raw(code)
        };
        ToolOutput {
            status,
            stdout: stdout.to_vec(),
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn compatibility_adapter_distinguishes_findings_failures_and_wrong_versions() {
        // Exercise the production classifiers without making their meaning race
        // two fsyncs and two real children against an unrelated one-second clock.
        // Native end-to-end execution is retained in check-gate.py; the separate
        // real-child deadline/output-cap tests below still enforce those bounds.
        let findings = br#"[{"id":"api-path-removed","level":3}]"#;
        let (exit, report) = breaking_report(tool_output(1, findings)).unwrap();
        assert_eq!(exit, 1);
        assert_eq!(report["compatible"], false);
        assert_eq!(report["findings"][0]["id"], "api-path-removed");

        for bytes in [b"[]".as_slice(), findings.as_slice()] {
            let (exit, report) = breaking_report(tool_output(0, bytes)).unwrap();
            assert_eq!(exit, 0);
            assert_eq!(report["compatible"], true);
        }
        for (code, bytes, kind) in [
            (1, b"[]".as_slice(), "oasdiff_failed_without_findings"),
            (2, findings.as_slice(), "oasdiff_failed"),
            (0, b"{}".as_slice(), "oasdiff_failed"),
            (0, b"not json".as_slice(), "invalid_oasdiff_report"),
        ] {
            let failure = breaking_report(tool_output(code, bytes)).unwrap_err();
            assert_eq!(failure.exit, 3);
            assert_eq!(failure.kind, kind);
        }
        for bytes in [b"oasdiff version 1.42.0".as_slice(), b"oasdiff v1.42.0"] {
            validate_version(&tool_output(0, bytes), OASDIFF_VERSION).unwrap();
        }
        for (code, bytes) in [
            (0, b"oasdiff version 0.0.1".as_slice()),
            (1, b"oasdiff version 1.42.0".as_slice()),
            (0, b"oasdiff version 1.42.00".as_slice()),
        ] {
            let failure = validate_version(&tool_output(code, bytes), OASDIFF_VERSION).unwrap_err();
            assert_eq!(failure.exit, 2);
            assert_eq!(failure.kind, "tool_version_mismatch");
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn expired_contract_budget_is_rejected_before_starting_another_tool() {
        let directory = Temporary::new(&std::env::temp_dir()).unwrap();
        // File preparation and the version probe share the command's deadline.
        // An expired budget must win before even trying to resolve a program.
        let deadline = tokio::time::Instant::now() - Duration::from_secs(1);
        let failure = tool(&directory.path.join("absent-tool"), &[], deadline)
            .await
            .err()
            .expect("expired command must fail");
        assert_eq!(failure.exit, 3);
        assert_eq!(failure.kind, "tool_deadline_exceeded");
    }

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn ready_tool_output_cannot_complete_after_the_absolute_deadline() {
        let deadline = tokio::time::Instant::now() - Duration::from_secs(1);
        // Tokio polls the inner future first: fully collected output can be
        // ready when a delayed caller resumes after the timer has expired.
        // Reproduce that documented poll ordering without native scheduling,
        // sleeping or filesystem timing, then use the real success finalizer.
        let output = tokio::time::timeout_at(deadline, std::future::ready(tool_output(0, b"[]")))
            .await
            .expect("ready-first timeout behavior is the counterexample");
        let failure = complete_tool_output(output, deadline)
            .err()
            .expect("late collected output must not report success");
        assert_eq!(failure.exit, 3);
        assert_eq!(failure.kind, "tool_deadline_exceeded");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tools_have_finite_deadlines_and_output_limits() {
        let directory = Temporary::new(&std::env::temp_dir()).unwrap();
        let program = executable(&directory, "while :; do :; done");
        let failure = tool(
            &program,
            &[],
            tokio::time::Instant::now() + Duration::from_millis(30),
        )
        .await;
        assert!(matches!(
            failure,
            Err(Failure {
                kind: "tool_deadline_exceeded",
                ..
            })
        ));
        executable(&directory, "while :; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'; done");
        let failure = tool(
            &program,
            &[],
            tokio::time::Instant::now() + Duration::from_secs(5),
        )
        .await;
        assert!(matches!(
            failure,
            Err(Failure {
                kind: "tool_output_exceeded_limit",
                ..
            })
        ));
    }
}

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

#[derive(Args, Debug)]
pub(crate) struct ContractArgs {
    #[command(subcommand)]
    command: ContractCommand,
}

#[derive(Subcommand, Debug)]
enum ContractCommand {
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
        #[arg(long, default_value = "oasdiff")]
        tool: PathBuf,
        #[arg(long, default_value_t = 60_000)]
        timeout_ms: u64,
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
struct Failure {
    exit: u8,
    kind: &'static str,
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
        ContractCommand::Snapshot { json, .. } => (*json, "contract.snapshot"),
        ContractCommand::Breaking { json, .. } => (*json, "contract.breaking"),
        ContractCommand::Sdk { json, .. } => (*json, "contract.sdk"),
    };
    let document = match api.openapi() {
        Ok(document) => document,
        Err(_) => return crate::fail(machine, name, "invalid application contract", 1),
    };
    let result = match args.command {
        ContractCommand::Snapshot { output, check, .. } => snapshot(&document, &output, check),
        ContractCommand::Breaking {
            baseline,
            tool,
            timeout_ms,
            ..
        } => breaking(&document, &baseline, &tool, timeout_ms).await,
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

fn sorted(value: &Value) -> Value {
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

fn canonical(document: &Value) -> Result<Vec<u8>, Failure> {
    let mut bytes = serde_json::to_vec_pretty(&sorted(document))
        .map_err(|_| Failure::input("invalid_document"))?;
    bytes.push(b'\n');
    if bytes.len() > MAX_DOCUMENT {
        return Err(Failure::input("document_too_large"));
    }
    Ok(bytes)
}

fn read_document(path: &Path) -> Result<Value, Failure> {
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
    if bytes.len() > MAX_DOCUMENT {
        return Err(Failure::input("document_too_large"));
    }
    let document: Value =
        serde_json::from_slice(&bytes).map_err(|_| Failure::input("snapshot_not_valid_json"))?;
    validate_local_document(&document)?;
    Ok(document)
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
    // Overwriting is explicit through this command, but symlinks/directories are
    // rejected. Write through an owned sibling, then atomically replace on Unix.
    if fs::symlink_metadata(output).is_ok_and(|meta| !meta.is_file()) {
        return Err(Failure::input("snapshot_target_must_be_a_regular_file"));
    }
    let temporary = Temporary::new(parent(output))?;
    let pending = temporary.path.join("snapshot.json");
    write_new(&pending, &bytes)?;
    // Never unlink the old snapshot before the replacement has succeeded.
    fs::rename(pending, output).map_err(|_| Failure::runtime("snapshot_replace_failed"))?;
    Ok((0, json!({"mode":"write", "bytes":bytes.len()})))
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
    async fn collect(reader: impl tokio::io::AsyncRead + Unpin) -> Result<Vec<u8>, Failure> {
        let mut bytes = Vec::new();
        reader
            .take(MAX_TOOL_OUTPUT as u64 + 1)
            .read_to_end(&mut bytes)
            .await
            .map_err(|_| Failure::runtime("tool_output_failed"))?;
        if bytes.len() > MAX_TOOL_OUTPUT {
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
            collect(stdout),
            collect(stderr),
        )
    })
    .await;
    match result {
        Ok(Ok((status, stdout, _stderr))) => Ok(ToolOutput { status, stdout }),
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

async fn version(
    program: &Path,
    argument: &str,
    expected: &str,
    deadline: tokio::time::Instant,
) -> Result<(), Failure> {
    let output = tool(program, &[argument.into()], deadline).await?;
    if !output.status.success()
        || !String::from_utf8_lossy(&output.stdout)
            .split_whitespace()
            .any(|v| v.trim_start_matches('v') == expected)
    {
        return Err(Failure::input("tool_version_mismatch"));
    }
    Ok(())
}

async fn breaking(
    document: &Value,
    baseline: &Path,
    program: &Path,
    timeout_ms: u64,
) -> Result<(u8, Value), Failure> {
    let deadline = tokio::time::Instant::now() + timeout(timeout_ms)?;
    validate_local_document(document)?;
    let baseline = read_document(baseline)?;
    let temporary = Temporary::new(&std::env::temp_dir())?;
    let previous = temporary.path.join("baseline.json");
    let current = temporary.path.join("candidate.json");
    write_new(&previous, &canonical(&baseline)?)?;
    write_new(&current, &canonical(document)?)?;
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
            !operation["operationId"]
                .as_str()
                .is_some_and(|id| !id.trim().is_empty())
        })
    {
        return Err(Failure::input("sdk_requires_named_operations"));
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
    write_new(
        &generated.join("apikit-generation.json"),
        &canonical(&manifest)?,
    )?;
    write_new(
        &generated.join("apikit.openapi.json"),
        &canonical(document)?,
    )?;
    // Publish only complete generation output. Never overwrite an SDK tree.
    fs::rename(generated, output).map_err(|_| Failure::runtime("sdk_publish_failed"))?;
    Ok((0, manifest))
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[cfg(unix)]
    fn executable(directory: &Temporary, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = directory.path.join("tool");
        fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        path
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn compatibility_adapter_distinguishes_findings_failures_and_wrong_versions() {
        let directory = Temporary::new(&std::env::temp_dir()).unwrap();
        let baseline = directory.path.join("baseline.json");
        fs::write(&baseline, canonical(&spec()).unwrap()).unwrap();
        let program = executable(&directory, "if [ \"$1\" = --version ]; then printf 'oasdiff version 1.42.0'; exit 0; fi\nprintf '[{\"id\":\"api-path-removed\",\"level\":3}]'; exit 1");
        assert_eq!(
            breaking(&spec(), &baseline, &program, 1000)
                .await
                .unwrap()
                .0,
            1
        );
        executable(&directory, "if [ \"$1\" = --version ]; then printf 'oasdiff version 1.42.0'; exit 0; fi\nprintf '[]'; exit 1");
        assert_eq!(
            breaking(&spec(), &baseline, &program, 1000)
                .await
                .unwrap_err()
                .exit,
            3
        );
        executable(&directory, "printf 'oasdiff version 0.0.1'");
        assert_eq!(
            breaking(&spec(), &baseline, &program, 1000)
                .await
                .unwrap_err()
                .kind,
            "tool_version_mismatch"
        );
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

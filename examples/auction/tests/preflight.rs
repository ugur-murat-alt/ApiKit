//! Every kind of release problem, made on purpose: preflight must find it,
//! repair what a tool may repair and refuse the rest.
//!
//! This program starts itself. With `AUCTION_VARIANT` it is the command line of
//! a variant of the server, otherwise it runs the scenarios in a fresh Git
//! checkout. Compatibility needs the real oasdiff: name it in `APIKIT_OASDIFF`.
use apikit::{operations::Operation, prelude::*};
use apikit_auction::{application, operations, serve, services, suite, KEY};
use apikit_cli::{FixtureStep, HeaderSource, RequestSpec, TestFixture, TestSuite};
use async_trait::async_trait;
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    sync::Arc,
};

const VARIANT: &str = "AUCTION_VARIANT";
const SECRET: &str = "a-key-that-must-not-be-printed-anywhere";
const OTHER: &str = "OTHER_KEY";
const OTHER_SECRET: &str = "another-key-that-must-not-be-printed";
/// Too short for the authenticator.
const SHORT_SECRET: &str = "short-secret-key";

#[derive(serde::Deserialize, ApiModel, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Rename {
    lot: String,
    title: String,
}

struct Extra {
    starts: bool,
}

#[async_trait]
impl Resource for Extra {
    type Handle = ();
    async fn start(&self, _: &Registry) -> Result<(), ResourceError> {
        if self.starts {
            Ok(())
        } else {
            Err(ResourceError)
        }
    }
    async fn stop(&self, _: Arc<()>) -> Result<(), ResourceError> {
        Ok(())
    }
}

fn stranger() -> RequestSpec {
    RequestSpec::operation("lots.bid", json!({"lot": "clock", "amount": 1500}))
        .header("x-api-key", HeaderSource::Env { env: OTHER.into() })
}

fn variant(name: &str) -> (fn() -> Api, TestSuite) {
    match name {
        "good" => (application, suite()),
        // One more operation: nothing breaks, but nothing covers it either.
        "larger" => (
            || {
                serve(operations().add(
                    Operation::new("lots.rename", Access::Public),
                    |_, input: Rename| async move {
                        if input.lot != "clock" {
                            return Err(ApiError::invalid("no such lot"));
                        }
                        Ok(input.title)
                    },
                ))
            },
            suite(),
        ),
        "wrong" => (
            application,
            suite().case(
                TestFixture::new("wrong", RequestSpec::new("GET", "/lots"), 200)
                    .assert_json("/0/price", json!(1)),
            ),
        ),
        // Well formed, but no key the server knows; and no key at all.
        "stranger" => (
            application,
            suite()
                .case(TestFixture::new("stranger", stranger(), 200))
                .case({
                    let list = RequestSpec::new("GET", "/lots");
                    let mut case = TestFixture::new("prepared", list, 200);
                    case.setup.push(FixtureStep::new(stranger(), 200));
                    case
                })
                .case(TestFixture::new(
                    "anonymous",
                    RequestSpec::operation("lots.bid", json!({"lot": "clock", "amount": 1500})),
                    200,
                )),
        ),
        "invalid" => (
            || {
                application().route(
                    Endpoint::new(HttpMethod::Get, "/lots", Access::Public, 200),
                    || async { "twice" },
                )
            },
            suite(),
        ),
        "unreachable" => (
            || application().resource(ResourceSpec::new("mail", Extra { starts: false })),
            suite(),
        ),
        "unprobed" => (
            || application().resource(ResourceSpec::new("mail", Extra { starts: true })),
            suite(),
        ),
        other => panic!("unknown variant {other}"),
    }
}

fn main() -> ExitCode {
    if let Ok(name) = std::env::var(VARIANT) {
        let (factory, suite) = variant(&name);
        return tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(apikit_cli::run_with_factory_services(
                factory,
                suite,
                services(),
            ))
            .into();
    }
    // The ordinary harness is off; answer its listing call.
    if std::env::args().any(|argument| argument == "--list") {
        return ExitCode::SUCCESS;
    }
    a_wrong_setting_is_named();
    an_unknown_release_is_never_ready();
    a_first_release_is_over_once_it_is_tagged();
    let checkout = Checkout::new();
    a_first_release(&checkout);
    additive_changes_are_repaired(&checkout);
    skeletons_do_not_count_until_filled(&checkout);
    tests_are_never_adjusted(&checkout);
    refused_credentials_are_named(&checkout);
    broken_applications_are_reported_completely(&checkout);
    unread_inputs_are_not_green(&checkout);
    migrations_are_only_read(&checkout);
    let compatibility = breaking_changes_need_their_own_approval(&checkout);
    println!(
        "preflight scenarios: {} passed",
        11 + u8::from(compatibility)
    );
    if !compatibility {
        println!("NOT RUN: breaking_changes_need_their_own_approval needs APIKIT_OASDIFF");
    }
    ExitCode::SUCCESS
}

struct Checkout(PathBuf);

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Report {
    exit: i32,
    body: Value,
}

impl Checkout {
    fn new() -> Self {
        let checkout =
            Self(std::env::temp_dir().join(format!("apikit-preflight-{}", uuid::Uuid::new_v4())));
        fs::create_dir(&checkout.0).unwrap();
        checkout.git(&["init", "--quiet"]);
        checkout.configure(json!({}));
        checkout
    }

    fn git(&self, arguments: &[&str]) {
        let status = Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@localhost"])
            .args(["-c", "commit.gpgsign=false"])
            .args(arguments)
            .current_dir(&self.0)
            .status()
            .unwrap();
        assert!(status.success(), "git {arguments:?}");
    }

    fn commit(&self) {
        self.git(&["add", "--all"]);
        self.git(&["commit", "--quiet", "--allow-empty", "-m", "state"]);
    }

    /// Release the committed state and go on working.
    fn release(&self, tag: &str) {
        self.commit();
        self.git(&["tag", tag]);
        self.commit();
    }

    fn configure(&self, extra: Value) {
        let mut config = json!({
            "preflight_version": 1,
            "fixtures": "cases.json",
            "contract": {"snapshot": "contract.json", "released": {"tags": "v*"}},
            "typescript": {"output": "auction.ts"},
        });
        for (key, value) in extra.as_object().unwrap() {
            config[key] = value.clone();
        }
        self.write("apikit.preflight.json", &config.to_string());
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.path(name)).unwrap()
    }
    fn write(&self, name: &str, text: &str) {
        fs::write(self.path(name), text).unwrap();
    }

    fn command(&self, variant: &str, arguments: &[&str]) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command
            .args(arguments)
            .current_dir(&self.0)
            .env(VARIANT, variant)
            .env(OTHER, OTHER_SECRET)
            .env(KEY, SECRET);
        command
    }

    fn run(&self, mut command: Command) -> Report {
        let output = command.arg("--json").output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        let log = String::from_utf8_lossy(&output.stderr);
        for secret in [SECRET, OTHER_SECRET, SHORT_SECRET] {
            assert!(!text.contains(secret) && !log.contains(secret));
        }
        let body: Value = serde_json::from_str(&text)
            .unwrap_or_else(|_| panic!("no report\nstdout: {text}\nstderr: {log}"));
        let exit = output.status.code().unwrap();
        assert_eq!(body["exit_code"], exit);
        Report { exit, body }
    }

    /// Run preflight and hold every problem to the same standard.
    fn preflight(&self, variant: &str, arguments: &[&str]) -> Report {
        let mut all = vec!["preflight", "--allow-write"];
        all.extend(arguments);
        let report = self.run(self.command(variant, &all));
        for problem in report.problems() {
            for key in ["code", "what", "where", "fix"] {
                assert!(
                    problem[key].as_str().is_some_and(|text| !text.is_empty()),
                    "{key}: {problem}"
                );
            }
            // The retry checks the same thing, so it cannot succeed yet.
            let retry: Vec<_> = problem["retry"]
                .as_array()
                .unwrap()
                .iter()
                .map(|argument| argument.as_str().unwrap())
                .collect();
            if !retry.is_empty() && retry != ["openapi"] {
                let again = self.run(self.command(variant, &retry));
                assert_ne!(again.exit, 0, "{problem}");
            }
        }
        report
    }
}

impl Report {
    fn check(&self, name: &str) -> &Value {
        self.body["checks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|check| check["name"] == name)
            .unwrap()
    }
    fn state(&self, name: &str) -> &str {
        self.check(name)["state"].as_str().unwrap()
    }
    fn problems(&self) -> Vec<&Value> {
        self.body["checks"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|check| check["problems"].as_array().unwrap())
            .collect()
    }
    fn codes(&self) -> Vec<&str> {
        self.problems()
            .iter()
            .map(|problem| problem["code"].as_str().unwrap())
            .collect()
    }
    fn problem(&self, code: &str) -> &Value {
        self.problems()
            .into_iter()
            .find(|problem| problem["code"] == code)
            .unwrap_or_else(|| panic!("no {code}: {}", self.body))
    }
    #[track_caller]
    fn expect(&self, verdict: &str, exit: i32, codes: &[&str]) {
        let found: Vec<_> = self
            .problems()
            .iter()
            .map(|problem| {
                format!(
                    "{}: {} ({})",
                    problem["code"], problem["what"], problem["where"]
                )
            })
            .collect();
        assert_eq!(self.codes(), codes, "{found:#?}");
        assert_eq!(self.body["verdict"], verdict, "{found:#?}");
        assert_eq!(self.exit, exit);
    }
}

fn oasdiff() -> Option<PathBuf> {
    std::env::var_os("APIKIT_OASDIFF").map(PathBuf::from)
}

/// The report names the setting and what it may say.
fn a_wrong_setting_is_named() {
    let checkout = Checkout::new();
    let forms = [
        r#"{"tags": "v*"}"#,
        r#"{"first": "v*"}"#,
        r#"{"file": PATH}"#,
    ];
    let released = |value: Value| json!({"contract": {"snapshot": "c.json", "released": value}});
    for (extra, expected) in [
        (
            released(json!("never")),
            [&["contract.released", "\"never\""][..], &forms].concat(),
        ),
        (
            released(json!({"tag": "v*"})),
            [&["contract.released", "tag"][..], &forms].concat(),
        ),
        (
            released(json!({"tags": 1})),
            [&["contract.released"][..], &forms].concat(),
        ),
        (
            json!({"contarct": {}}),
            vec!["`contarct`", "`contract`", "`waived`"],
        ),
        (
            json!({"contract": {"snapshots": "c.json"}}),
            vec!["`snapshots`", "`snapshot`", "`released`"],
        ),
        (
            json!({"preflight_version": 2}),
            vec!["preflight_version", "1"],
        ),
    ] {
        checkout.configure(extra);
        let output = checkout
            .command("good", &["preflight", "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let text = report["error"].as_str().unwrap();
        for part in ["apikit.preflight.json"].iter().chain(&expected) {
            assert!(text.contains(part), "{part} is missing in {text}");
        }
    }
}

/// A snapshot anybody can rewrite does not say what clients were given.
fn an_unknown_release_is_never_ready() {
    let checkout = Checkout::new();
    checkout.configure(json!({"contract": {"snapshot": "contract.json"}}));
    let snapshot = ["contract", "snapshot", "--output", "contract.json"];
    checkout.preflight("good", &["--fix"]);
    let mut released: Value = serde_json::from_str(&checkout.read("contract.json")).unwrap();
    released["paths"]["/gone"] = released["paths"]["/lots"].clone();
    checkout.write("contract.json", &released.to_string());
    checkout.commit();
    // Refreshing the snapshot removes the only trace of the lost route.
    let output = checkout.command("good", &snapshot).output().unwrap();
    assert!(output.status.success());
    checkout.commit();
    let report = checkout.preflight("good", &[]);
    report.expect("partially_verified", 2, &["release_unknown"]);
    let note = report.check("contract")["note"].as_str().unwrap();
    assert!(!note.contains("compatible"), "{note}");
}

/// A setting that was right for the first release must not hide a break in the
/// second one.
fn a_first_release_is_over_once_it_is_tagged() {
    let checkout = Checkout::new();
    checkout
        .configure(json!({"contract": {"snapshot": "contract.json", "released": {"first": "v*"}}}));
    // Without a commit there is no history to ask.
    let report = checkout.preflight("good", &["--fix"]);
    assert_eq!(
        report.problem("history_not_readable")["state"],
        "incomplete"
    );
    checkout.commit();
    checkout.preflight("good", &["--fix"]);
    // Another program of the same repository; its releases are not ours.
    checkout.release("web-v3.0.0");
    checkout.preflight("good", &[]).expect("ready", 0, &[]);

    let current = checkout.read("contract.json");
    let mut released: Value = serde_json::from_str(&current).unwrap();
    released["paths"]["/gone"] = released["paths"]["/lots"].clone();
    checkout.write("contract.json", &released.to_string());
    checkout.release("v1.0.0");
    checkout.write("contract.json", &current);
    checkout.commit();
    let tool = oasdiff().unwrap_or_else(|| "/missing/oasdiff".into());
    let report = checkout.preflight("good", &["--oasdiff", tool.to_str().unwrap()]);
    if oasdiff().is_some() {
        report.expect("not_ready", 1, &["first_release_over", "breaking_change"]);
    } else {
        report.expect(
            "partially_verified",
            2,
            &["first_release_over", "tool_not_available"],
        );
    }
    let fix = report.problem("first_release_over")["fix"]
        .as_str()
        .unwrap();
    assert!(fix.contains(r#"{"tags": "v*"}"#), "{fix}");

    // Also when nothing broke: the setting would hide the next break wherever
    // the tags are missing.
    checkout.release("v1.1.0");
    checkout
        .preflight("good", &[])
        .expect("partially_verified", 2, &["first_release_over"]);

    // A shortened history cannot say that nothing was released.
    let short = std::env::temp_dir().join(format!("apikit-preflight-{}", uuid::Uuid::new_v4()));
    let source = format!("file://{}", checkout.0.display());
    checkout.git(&[
        "clone",
        "--quiet",
        "--depth=1",
        "--no-tags",
        &source,
        short.to_str().unwrap(),
    ]);
    Checkout(short)
        .preflight("good", &[])
        .expect("partially_verified", 2, &["history_shallow"]);
}

fn a_first_release(checkout: &Checkout) {
    // Without a tag nobody knows whether this is the first release.
    checkout.commit();
    let report = checkout.preflight("good", &[]);
    assert_eq!(report.problem("release_not_found")["state"], "incomplete");
    assert_eq!(report.problem("snapshot_missing")["repairable"], false);

    // Saying so is a separate, explicit state.
    checkout
        .configure(json!({"contract": {"snapshot": "contract.json", "released": {"first": "v*"}}}));
    checkout.commit();
    let missing = [
        "fixtures_missing",
        "snapshot_missing",
        "client_types_missing",
    ];
    let report = checkout.preflight("good", &[]);
    report.expect("not_ready", 1, &missing);
    for code in missing {
        let problem = report.problem(code);
        assert_eq!(problem["repairable"], true);
        assert!(problem["diff"].as_str().unwrap().starts_with("+ "));
    }
    // Showing a repair is not doing it.
    assert!(!checkout.path("contract.json").exists() && !checkout.path("auction.ts").exists());

    let report = checkout.preflight("good", &["--fix"]);
    assert_eq!(report.body["repairs"].as_array().unwrap().len(), 3);
    // Repaired and proven, but the files are not part of a commit yet.
    report.expect("partially_verified", 2, &["uncommitted_changes"]);
    checkout.commit();
    let report = checkout.preflight("good", &[]);
    report.expect("ready", 0, &[]);
    assert_eq!(
        report.check("source")["details"]["commit"]
            .as_str()
            .unwrap()
            .len(),
        40
    );
    assert!(report.body["build"]["profile"].is_string());
    assert_eq!(report.state("migrations"), "not_configured");
    assert_eq!(
        report.check("contract")["details"]["released"],
        json!({"first": "v*"})
    );

    checkout.configure(json!({}));
    checkout.release("v1.0.0");
    let report = checkout.preflight("good", &[]);
    report.expect("ready", 0, &[]);
    let released = &report.check("contract")["details"]["released"];
    assert_eq!(released["tag"], "v1.0.0");
    assert_eq!(released["commit"].as_str().unwrap().len(), 40);
}

fn additive_changes_are_repaired(checkout: &Checkout) {
    let before = checkout.read("contract.json");
    let Some(tool) = oasdiff() else {
        // Without the tool nobody knows that the change is harmless.
        let report = checkout.preflight("larger", &["--fix", "--oasdiff", "/missing/oasdiff"]);
        assert_eq!(report.exit, 1);
        assert_eq!(report.problem("snapshot_outdated")["repairable"], false);
        assert_eq!(checkout.read("contract.json"), before);
        return;
    };
    let tool = tool.to_str().unwrap();
    let report = checkout.preflight("larger", &["--oasdiff", "/missing/oasdiff"]);
    report.expect(
        "not_ready",
        1,
        &[
            "case_missing",
            "tool_not_available",
            "snapshot_outdated",
            "client_types_outdated",
        ],
    );
    assert_eq!(report.problem("snapshot_outdated")["repairable"], false);
    assert_eq!(report.problem("tool_not_available")["state"], "incomplete");

    let report = checkout.preflight("larger", &["--oasdiff", tool]);
    report.expect(
        "not_ready",
        1,
        &["case_missing", "snapshot_outdated", "client_types_outdated"],
    );
    assert_eq!(
        report.problem("case_missing")["where"],
        "operation lots.rename"
    );
    let diff = report.problem("client_types_outdated")["diff"]
        .as_str()
        .unwrap();
    assert!(diff.contains("+   \"lots.rename\""), "{diff}");
    assert_eq!(checkout.read("contract.json"), before);

    let report = checkout.preflight("larger", &["--fix", "--oasdiff", tool]);
    report.expect(
        "partially_verified",
        2,
        &["uncommitted_changes", "case_unfilled"],
    );
    assert!(checkout.read("contract.json").contains("lots.rename"));
    // Back to the released state for the other scenarios.
    checkout.git(&["checkout", "--quiet", "."]);
}

fn skeletons_do_not_count_until_filled(checkout: &Checkout) {
    // The rest of the contract stays outdated here; only the tests matter.
    checkout.preflight("larger", &["--fix", "--oasdiff", "/missing/oasdiff"]);
    let skeleton = checkout.read("cases.json");
    assert!(
        skeleton.contains("\"id\": \"CALL:lots.rename\""),
        "{skeleton}"
    );
    assert!(skeleton.contains("credential headers"));
    let tests = |expected: &str, codes: &[&str]| {
        let report = checkout.preflight("larger", &["--oasdiff", "/missing/oasdiff"]);
        assert_eq!(report.state("tests"), expected, "{}", report.body);
        let found: Vec<_> = report.check("tests")["problems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|problem| problem["code"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(found, codes);
    };
    tests("incomplete", &["case_unfilled"]);
    // A second repair adds nothing.
    checkout.preflight("larger", &["--fix", "--oasdiff", "/missing/oasdiff"]);
    assert_eq!(checkout.read("cases.json"), skeleton);
    // Deleting only the marker line does not make an empty case count.
    let unmarked: String = skeleton
        .lines()
        .filter(|line| !line.contains("\"skip\""))
        .map(|line| format!("{line}\n"))
        .collect();
    checkout.write("cases.json", &unmarked);
    tests("incomplete", &["case_unfilled"]);
    let filled = unmarked
        .replacen("FILL_IN", "clock", 1)
        .replacen("FILL_IN", "Old clock", 1)
        .replacen(
            "\"request\": {",
            r#""request": {"headers": {"x-api-key": {"env": "AUCTION_KEY"}}, "#,
            1,
        );
    checkout.write("cases.json", &filled);
    tests("passed", &[]);
    checkout.git(&["checkout", "--quiet", "."]);
}

fn tests_are_never_adjusted(checkout: &Checkout) {
    let report = checkout.preflight("wrong", &["--fix"]);
    report.expect("not_ready", 1, &["case_failed"]);
    let problem = report.problem("case_failed");
    assert_eq!(problem["repairable"], false);
    assert_eq!(problem["where"], "case wrong (GET /lots)");
    assert_eq!(report.body["repairs"], json!([]));
}

fn refused_credentials_are_named(checkout: &Checkout) {
    // A key this server can never accept: found before any case runs.
    let with_short_key = |arguments: &[&str]| {
        let mut command = checkout.command("good", arguments);
        command.env(KEY, SHORT_SECRET);
        checkout.run(command)
    };
    let report = with_short_key(&["preflight", "--allow-write"]);
    assert_eq!(report.exit, 1);
    let problem = report.problem("AK_CREDENTIAL_UNUSABLE");
    let place = problem["where"].as_str().unwrap();
    assert!(place.contains("x-api-key: not 32 to 4096"), "{place}");
    assert_eq!(with_short_key(&["doctor"]).exit, 1);
    let refused: Vec<_> = report
        .problems()
        .into_iter()
        .filter(|problem| problem["code"] == "credential_refused")
        .collect();
    assert_eq!(refused.len(), 5, "{}", report.body);
    assert_eq!(refused.len(), 6, "{}", report.body);
    for problem in refused {
        let fix = problem["fix"].as_str().unwrap();
        assert!(fix.contains("x-api-key"), "{fix}");
        assert!(!fix.contains("function"), "{fix}");
    }

    let report = checkout.preflight("stranger", &[]);
    report.expect(
        "not_ready",
        1,
        &[
            "credential_refused",
            "credential_refused",
            "credential_missing",
        ],
    );
    assert_eq!(report.state("resources"), "passed");
    let missing = report.problem("credential_missing");
    assert!(missing["fix"].as_str().unwrap().contains("no credential"));
    // The test command alone gives the same advice.
    let report = checkout
        .run(checkout.command("stranger", &["test", "--case", "stranger", "--allow-write"]));
    let hint = report.body["cases"][0]["hint"].as_str().unwrap();
    assert!(hint.contains("credential"), "{hint}");
}

fn broken_applications_are_reported_completely(checkout: &Checkout) {
    let report = checkout.preflight("invalid", &["--fix"]);
    assert_eq!(report.exit, 1);
    assert_eq!(report.state("application"), "failed");
    // Every check is listed; none that did not run looks fine.
    for name in ["resources", "tests", "contract", "typescript"] {
        assert_eq!(report.state(name), "incomplete");
    }
    let report = checkout.preflight("unreachable", &[]);
    assert_eq!((report.exit, report.state("resources")), (3, "failed"));
    assert_eq!(report.state("contract"), "passed");
    checkout
        .preflight("unprobed", &[])
        .expect("partially_verified", 2, &["AK_HEALTH_UNPROBED"]);
}

fn unread_inputs_are_not_green(checkout: &Checkout) {
    let mut command = checkout.command("good", &["preflight", "--allow-write"]);
    command.env_remove(KEY);
    let report = checkout.run(command);
    report.expect(
        "partially_verified",
        2,
        &["AK_CREDENTIAL_UNAVAILABLE", "tests_not_run"],
    );

    let report = checkout.run(checkout.command("good", &["preflight"]));
    assert_eq!(report.exit, 2);
    assert!(report
        .codes()
        .iter()
        .all(|code| *code == "write_not_enabled"));

    // The tag still knows the released contract, so a damaged snapshot is only
    // a derived file. A damaged copy of the release is not.
    let snapshot = checkout.read("contract.json");
    checkout.write("contract.json", "{");
    let report = checkout.preflight("good", &["--fix"]);
    report.expect("ready", 0, &[]);
    assert_eq!(checkout.read("contract.json"), snapshot);
    checkout.write("released.json", "{");
    checkout.configure(json!({
        "contract": {"snapshot": "contract.json", "released": {"file": "released.json"}}
    }));
    let report = checkout.preflight("good", &["--fix"]);
    assert_eq!(report.state("contract"), "failed");
    assert_eq!(checkout.read("released.json"), "{");
    checkout.git(&["checkout", "--quiet", "."]);
    fs::remove_file(checkout.path("released.json")).unwrap();

    let recorded = checkout.read("apikit.preflight.json");
    checkout.write("apikit.preflight.json", r#"{"preflight_version": 1}"#);
    let report = checkout.preflight("good", &[]);
    report.expect(
        "partially_verified",
        2,
        &["uncommitted_changes", "contract_not_recorded"],
    );
    let waive = |name: &str| {
        checkout.write(
            "apikit.preflight.json",
            &json!({"preflight_version": 1, "waived": {name: "no clients outside"}}).to_string(),
        );
        checkout.commit();
        checkout.run(checkout.command("good", &["preflight", "--allow-write"]))
    };
    let report = waive("contract");
    report.expect("ready", 0, &[]);
    assert_eq!(report.state("contract"), "waived");
    assert_eq!(report.check("contract")["note"], "no clients outside");
    // Tests cannot be waived.
    assert_eq!(waive("tests").exit, 2);
    checkout.write("apikit.preflight.json", &recorded);
    checkout.commit();
}

fn migrations_are_only_read(checkout: &Checkout) {
    let database = checkout.path("lots.sqlite");
    fs::create_dir(checkout.path("migrations")).unwrap();
    checkout.write(
        "migrations/0001_lots.sql",
        "CREATE TABLE lots (id TEXT PRIMARY KEY);",
    );
    checkout.write(
        "apikit.migrations.json",
        &json!({"migration_version": 1, "targets": {"test": {
            "driver": "sqlite", "database": "env:AUCTION_DATABASE", "migrations": "migrations",
            "environment": "test", "authorized": true, "allow_write": true,
        }}})
        .to_string(),
    );
    checkout.configure(
        json!({"migrations": {"config": "apikit.migrations.json", "targets": ["test"]}}),
    );
    fs::write(&database, "").unwrap();
    checkout.commit();
    let run = |arguments: &[&str]| {
        let mut command = checkout.command("good", arguments);
        command.env("AUCTION_DATABASE", format!("sqlite:{}", database.display()));
        checkout.run(command)
    };
    let report = run(&["preflight", "--allow-write", "--fix"]);
    if cfg!(feature = "migrations") {
        report.expect("not_ready", 1, &["migration_pending"]);
        assert_eq!(report.problem("migration_pending")["repairable"], false);
        assert_eq!(fs::metadata(&database).unwrap().len(), 0);
        let apply = [
            "migrate",
            "--target",
            "test",
            "--apply",
            "--allow-write",
            "--confirm-target",
            "test",
        ];
        assert_eq!(run(&apply).exit, 0);
        let report = run(&["preflight", "--allow-write"]);
        assert_eq!(report.state("migrations"), "passed", "{}", report.body);
    } else {
        report.expect("partially_verified", 2, &["migration_driver_disabled"]);
    }
    checkout.git(&["checkout", "--quiet", "."]);
    checkout.configure(json!({}));
    checkout.commit();
}

/// Returns whether it could run.
fn breaking_changes_need_their_own_approval(checkout: &Checkout) -> bool {
    let Some(tool) = oasdiff() else {
        return false;
    };
    let tool = tool.to_str().unwrap();
    let released = |checkout: &Checkout, name: &str| {
        let output = checkout
            .command("larger", &["contract", "snapshot", "--output", name])
            .output()
            .unwrap();
        assert!(output.status.success());
    };
    // The last release had an operation this version lacks.
    released(checkout, "contract.json");
    checkout.release("v1.1.0");
    let before = checkout.read("contract.json");
    let report = checkout.preflight("good", &["--fix", "--oasdiff", tool]);
    report.expect("not_ready", 1, &["breaking_change", "snapshot_outdated"]);
    assert_eq!(
        report.problem("breaking_change")["where"],
        "operation lots.rename"
    );
    assert_eq!(report.problem("snapshot_outdated")["repairable"], false);
    assert_eq!(checkout.read("contract.json"), before);

    // Writing the snapshot by other means does not hide it either.
    let status = checkout
        .command(
            "good",
            &["contract", "snapshot", "--output", "contract.json"],
        )
        .output()
        .unwrap();
    assert!(status.status.success());
    checkout.commit();
    let report = checkout.preflight("good", &["--oasdiff", tool]);
    report.expect("not_ready", 1, &["breaking_change"]);

    let digest = report.check("contract")["details"]["breaking_digest"]
        .as_str()
        .unwrap()
        .to_owned();
    let accept = |digest: &str| {
        checkout.preflight("good", &["--oasdiff", tool, "--accept-breaking", digest])
    };
    assert_eq!(accept("0000000000000000").exit, 1);
    let report = accept(&digest);
    report.expect("ready", 0, &[]);
    assert_eq!(
        report.check("contract")["details"]["accepted_breaking"],
        json!(digest)
    );
    // The tag on the checked commit is the release under test, not the last one.
    checkout.git(&["tag", "v2.0.0"]);
    let report = checkout.preflight("good", &["--oasdiff", tool]);
    report.expect("not_ready", 1, &["breaking_change"]);

    // A copy of the released contract serves projects without release tags.
    released(checkout, "released.json");
    checkout.configure(json!({
        "contract": {"snapshot": "contract.json", "released": {"file": "released.json"}}
    }));
    checkout.commit();
    accept(&digest).expect("ready", 0, &[]);
    // The approval is for that change only.
    let mut other: Value = serde_json::from_str(&checkout.read("released.json")).unwrap();
    other["paths"]["/gone"] = other["paths"]["/lots"].clone();
    checkout.write("released.json", &other.to_string());
    assert_eq!(accept(&digest).exit, 1);

    // What follows a reply is as much a promise as the reply.
    let output = checkout
        .command(
            "good",
            &["contract", "snapshot", "--output", "released.json"],
        )
        .output()
        .unwrap();
    assert!(output.status.success());
    let mut other: Value = serde_json::from_str(&checkout.read("released.json")).unwrap();
    other["x-apikit-operations"]["lots.follow"]["events"] = json!({
        "type": "object", "required": ["id", "currency"],
        "properties": {"id": {"type": "string"}, "currency": {"type": "string"}},
    });
    checkout.write("released.json", &other.to_string());
    let report = checkout.preflight("good", &["--oasdiff", tool]);
    assert_eq!(report.exit, 1);
    assert_eq!(
        report.problem("breaking_change")["where"],
        "events of operation lots.follow"
    );
    assert!(Path::new(tool).exists());
    true
}

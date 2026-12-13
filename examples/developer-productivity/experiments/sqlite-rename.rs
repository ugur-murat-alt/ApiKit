// Appended to the frozen existing HTTP acceptance helpers, with one consumer.
async fn conditional_rename(router: &Router) -> Outcome<usize> {
    let mut cases = 0;
    json_request(router, "POST", "/v1/items", json!({"name":"alpha"}), 201).await?;
    cases += 1;
    json_request(router, "POST", "/v1/items", json!({"name":"taken"}), 201).await?;
    cases += 1;
    let route = "/v1/items/1/rename";
    equal(
        json_request(router, "POST", route,
            json!({"expected_name":"alpha","new_name":"beta"}), 200).await?,
        json!({"id":1,"name":"beta"}), "conditional rename result",
    )?;
    cases += 1;
    json_request(router, "POST", route,
        json!({"expected_name":"alpha","new_name":"stale"}), 409).await?;
    cases += 1;
    json_request(router, "POST", route,
        json!({"expected_name":"beta","new_name":"taken"}), 409).await?;
    cases += 1;
    equal(read(router, "/v1/items/1", 200).await?,
        json!({"id":1,"name":"beta"}), "failed rename preserved state")?;
    cases += 1;
    for body in [
        json!({"expected_name":"beta","new_name":" "}),
        json!({"expected_name":"beta","new_name":"x".repeat(65)}),
        json!({"expected_name":"","new_name":"gamma"}),
        json!({"expected_name":"x".repeat(65),"new_name":"gamma"}),
        json!({"expected_name":"beta","new_name":"gamma","extra":true}),
        json!({"new_name":"gamma"}),
    ] {
        json_request(router, "POST", route, body, 422).await?;
        cases += 1;
    }
    let body = json!({"expected_name":"beta","new_name":"gamma"});
    json_request(router, "POST", "/v1/items/0/rename", body.clone(), 422).await?;
    cases += 1;
    json_request(router, "POST", "/v1/items/999/rename", body, 404).await?;
    cases += 1;
    equal(read(router, "/v1/items/1", 200).await?,
        json!({"id":1,"name":"beta"}), "invalid rename preserved state")?;
    cases += 1;
    let attempts = ["winner-one", "winner-two"].map(|name| {
        let router = router.clone();
        async move {
            router.oneshot(request("POST", route, Body::from(
                json!({"expected_name":"beta","new_name":name}).to_string(),
            ))).await.map_err(|_| "router failed")
        }
    });
    let [first, second] = attempts;
    let (first, second) = tokio::join!(first, second);
    let first = first?;
    let second = second?;
    let statuses = [first.status().as_u16(), second.status().as_u16()];
    if statuses != [200, 409] && statuses != [409, 200] {
        return Err("conditional rename did not select exactly one winner".into());
    }
    cases += 1;
    let a = response_value(first, statuses[0], false).await?;
    cases += 1;
    let b = response_value(second, statuses[1], false).await?;
    cases += 1;
    let winner = if statuses[0] == 200 { a } else { b };
    equal(read(router, "/v1/items/1", 200).await?, winner, "atomic winner persisted")?;
    cases += 1;
    equal(read(router, "/v1/items/2", 200).await?,
        json!({"id":2,"name":"taken"}), "other item unchanged")?;
    cases += 1;
    Ok(cases)
}

async fn run() -> Value {
    let mut checks = Vec::new();
    for (name, task) in [("existing_sqlite_acceptance", false), ("conditional_rename_acceptance", true)] {
        let result: Outcome<usize> = async {
            let app = subject_app::sqlite::build().await.map_err(|_| "fixture startup failed")?;
            let router = app.router();
            let result = if task { conditional_rename(&router).await } else { sqlite(&router).await };
            drop(router);
            let cleanup = app.shutdown().await;
            if cleanup.is_err() {
                return Err("fixture cleanup failed".into());
            }
            result
        }.await;
        checks.push(match result {
            Ok(count) => json!({"name":name,"passed":true,"accepted_cases":count,"cleanup":true}),
            Err(error) => json!({"name":name,"passed":false,"error":error}),
        });
    }
    json!({"protocol_version":1,"task":"sqlite-rename-v1",
        "passed":checks.iter().all(|value| value["passed"] == true),"checks":checks})
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    if std::env::args().skip(1).collect::<Vec<_>>() != ["--allow-write"] {
        return std::process::ExitCode::from(2);
    }
    let result = run().await;
    println!("{}", result);
    std::process::ExitCode::from(if result["passed"] == true { 0 } else { 1 })
}

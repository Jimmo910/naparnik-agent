//! The list of commands and the prompts that begin with one.

#![cfg(test)]

use super::*;

impl Place {
    /// A command of the user and one of the project, which is not trusted.
    fn with_commands() -> Self {
        let place = Self::new();
        let commands = [
            ("user", "hello", "Скажи: {{ARGUMENTS}}"),
            ("project", "theirs", "Команда проекта"),
        ];
        for (base, name, content) in commands {
            let dir = place.root().join(base).join(".workmate/commands");
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name}.md")), content).unwrap();
        }
        place
    }
}

impl Client {
    /// The names of the list that follows the start of a session.
    async fn commands(&mut self) -> Vec<String> {
        let message = self.next().await;
        let update = &message["params"]["update"];
        assert_eq!(update["sessionUpdate"], "available_commands_update");
        let commands = update["availableCommands"].as_array().unwrap().iter();
        commands
            .map(|command| command["name"].as_str().unwrap().to_owned())
            .collect()
    }

    /// What the prompt `text` shows; it must end well.
    async fn answer_to(&mut self, session: &str, text: &str) -> String {
        self.updates.clear();
        self.say(7, session, text);
        let reply = self.reply().await;
        assert_eq!(reply["result"]["stopReason"], "end_turn", "{reply}");
        self.shown()
    }
}

/// The text of the only message sent to the model.
fn sent_text(server: &MockServer) -> String {
    let received = server.received();
    let sent = received.iter().find(|r| r.path == messages_path()).unwrap();
    sent.json()["content"].as_str().unwrap().to_owned()
}

fn simple_answer() -> MockResponse {
    MockResponse::sse(SseBuilder::answer("u1", "a1", "Готово").into_bytes())
}

#[tokio::test]
async fn a_command_is_carried_out_or_expanded_for_the_model() {
    let place = Place::with_commands();
    let server = MockServer::start();
    // For `/status`, then for the turn.
    expect_budget(&server);
    expect_message(&server, simple_answer());
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        let commands = client.commands().await;
        let has = |name: &str| commands.iter().any(|command| command == name);
        assert!(has("status") && has("init") && has("hello"), "{commands:?}");
        assert!(!has("theme") && !has("theirs"), "{commands:?}");

        let status = client.answer_to(&session, "/status all").await;
        assert!(status.contains(&session), "{status}");
        let tools = client.answer_to(&session, "/tools").await;
        assert!(tools.contains("read_file"), "{tools}");
        let theme = client.answer_to(&session, "/theme dark").await;
        let refused = text::only_in_terminal("/theme");
        assert!(theme.ends_with(&refused), "{theme}");
        // There is no conversation yet: the engine says so, and the prompt ends.
        let compact = client.answer_to(&session, "/compact").await;
        assert!(compact.contains(crate::text::WARNING), "{compact}");

        let done = client.answer_to(&session, "/hello мир").await;
        assert!(done.ends_with("Готово"), "{done}");
    })
    .await;
    server.verify();
    let sent = sent_text(&server);
    assert!(sent.contains("Скажи: мир"), "{sent}");
}

#[tokio::test]
async fn the_budget_shown_in_the_editor_gates_the_next_prompt() {
    let place = Place::new();
    let server = MockServer::start();
    let limit = json!({"used_percent": 98.0, "resets_at": null});
    let budget = json!({"limits": {"sliding_5h": limit, "weekly": null}});
    server.expect_request(
        Expectation::get("/public/v1/budget").respond(MockResponse::json(200, &budget)),
    );
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.commands().await;
        let shown = client.answer_to(&session, "/budget").await;
        assert!(shown.contains("98 %"), "{shown}");
        client.prompt(8, &session);
        let request = client.reply().await;
        assert_eq!(request["method"], "session/request_permission", "{request}");
        let title = request["params"]["toolCall"]["title"].as_str().unwrap();
        assert!(title.contains("98 %"), "{request}");
        client.choose(&request, "reject_once");
        assert_eq!(client.reply().await["id"], 8);
    })
    .await;
    server.verify();
}

#[tokio::test]
async fn a_command_of_an_untrusted_project_is_plain_text() {
    let place = Place::with_commands();
    let server = MockServer::start();
    expect_message(&server, simple_answer());
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        client.commands().await;
        client.answer_to(&session, "/theirs и ещё").await;
    })
    .await;
    server.verify();
    let sent = sent_text(&server);
    assert!(sent.contains("/theirs и ещё"), "{sent}");
    assert!(!sent.contains("Команда проекта"), "{sent}");
}

fn file(text: &str) -> Value {
    let resource = json!({"uri": "file:///outside/notes.txt", "text": text});
    json!({"type": "resource", "resource": resource})
}

#[tokio::test]
async fn review_keeps_the_line_break_between_attached_paths() {
    let place = Place::new();
    let server = MockServer::start();
    expect_message(&server, simple_answer());
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        let prompt = json!([
            {"type": "text", "text": "/review "},
            {"type": "resource_link", "name": "a", "uri": "file:///p/a"},
            {"type": "text", "text": "\n"},
            {"type": "resource_link", "name": "b", "uri": "file:///p/b"},
        ]);
        client.send(3, &session, &prompt);
        let reply = client.reply().await;
        assert_eq!(reply["result"]["stopReason"], "end_turn", "{reply}");
    })
    .await;
    server.verify();
    let sent = sent_text(&server);
    assert!(sent.contains("\n\n/p/a\n/p/b"), "{sent}");
}

#[tokio::test]
async fn a_skill_of_a_trusted_project_gets_the_attached_file() {
    let place = Place::new();
    let dir = place.project().join(".workmate/skills/skilled");
    std::fs::create_dir_all(&dir).unwrap();
    let skill = "---\ndescription: Навык\n---\nТекст навыка";
    std::fs::write(dir.join("SKILL.md"), skill).unwrap();
    let server = MockServer::start();
    expect_message(&server, simple_answer());
    expect_budget(&server);
    let load = place.load(&server.url());
    let load: Load = Arc::new(move |cwd: &Path| -> anyhow::Result<Context> {
        let mut ctx = load(cwd)?;
        ctx.config.project_trusted = true;
        Ok(ctx)
    });
    connect(&place, load, async |mut client| {
        let session = client.started().await;
        let commands = client.commands().await;
        assert!(commands.iter().any(|c| c == "skilled"), "{commands:?}");
        let prompt = json!([{"type": "text", "text": "/skilled "}, file("fake-notes")]);
        client.send(3, &session, &prompt);
        let reply = client.reply().await;
        assert_eq!(reply["result"]["stopReason"], "end_turn", "{reply}");
    })
    .await;
    server.verify();
    let sent = sent_text(&server);
    assert!(sent.contains("Текст навыка"), "{sent}");
    assert!(sent.contains("fake-notes"), "{sent}");
}

#[tokio::test]
async fn an_attachment_is_no_argument_and_a_link_no_command() {
    let place = Place::new();
    let server = MockServer::start();
    expect_message(&server, simple_answer());
    expect_budget(&server);
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        let prompt = json!([{"type": "text", "text": "/memory запомни"}, file("fake-notes")]);
        client.send(3, &session, &prompt);
        let reply = client.reply().await;
        assert_eq!(reply["result"]["stopReason"], "end_turn", "{reply}");
        let shown = client.shown();
        assert!(shown.ends_with(text::NO_ATTACHMENTS), "{shown}");
        let memory = client.answer_to(&session, "/memory").await;
        assert!(!memory.contains("fake-notes"), "{memory}");

        client.updates.clear();
        let blanks = json!([
            {"type": "text", "text": "/memory"},
            {"type": "text", "text": " "},
            {"type": "text", "text": "\n"},
        ]);
        client.send(8, &session, &blanks);
        assert_eq!(client.reply().await["result"]["stopReason"], "end_turn");
        assert_eq!(client.shown(), memory);

        let link = json!({"type": "resource_link", "name": "a", "uri": "file:/status"});
        client.send(4, &session, &json!([link]));
        let reply = client.reply().await;
        assert_eq!(reply["result"]["stopReason"], "end_turn", "{reply}");
    })
    .await;
    server.verify();
    assert!(sent_text(&server).contains("/status"));
}

/// The service does not answer before the end of the test.
#[tokio::test]
async fn a_running_command_can_be_cancelled_and_closed() {
    let place = Place::new();
    let server = MockServer::start();
    for _ in 0..2 {
        let never = MockResponse::json(200, &json!({})).delay(WAIT);
        server.expect_request(Expectation::get("/public/v1/budget").respond(never));
    }
    connect(&place, place.load(&server.url()), async |mut client| {
        let session = client.started().await;
        for (id, asked) in [(3, 1), (4, 2)] {
            client.say(id, &session, "/budget");
            while server.received().len() < asked {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            client.prompt(9, &session);
            assert_eq!(client.error(&json!(9)).await, rpc::INVALID_REQUEST);
            if id == 3 {
                client.cancel(&session);
            } else {
                client.request(5, "session/close", &json!({"sessionId": session}));
            }
            let reply = client.reply().await;
            assert_eq!(reply["id"], id, "{reply}");
            assert_eq!(reply["result"]["stopReason"], "cancelled", "{reply}");
        }
        assert_eq!(client.reply().await["id"], 5);
    })
    .await;
    server.verify();
}

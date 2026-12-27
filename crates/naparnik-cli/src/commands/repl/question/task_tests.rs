use naparnik_core::protocol::ToolKind;

use super::*;

#[test]
fn the_line_dialog_prints_all_sixty_lines_of_an_agent_task() {
    let mut renderer = crate::render::Renderer::new(Vec::new(), Vec::new());
    let summary = "research: files";
    renderer
        .event(&Event::ToolCallStarted {
            call_id: "c1".into(),
            name: "run_agent".into(),
            summary: summary.into(),
            kind: ToolKind::Client,
        })
        .unwrap();
    let task = (1..=60)
        .map(|n| format!("step {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    for agent in [Some(AgentQuestion::Start { sandboxed: true }), None] {
        let kind = ApprovalKind::Tool;
        let reason = agent.is_none().then_some("ask");
        let event = Event::ApprovalRequested {
            request_id: 7,
            call_id: Some("c1".into()),
            kind,
            summary: summary.into(),
            risk: Some(Risk::Execute),
            reason: reason.map(str::to_owned),
            preview: Some(task.clone()),
            agent,
            reads_outside: Vec::new(),
            always: None,
        };
        let preview = request_preview(&event, &renderer);
        let shown = request_text(kind, summary, reason, preview, None);
        let question = approval_question(kind, summary, reason);
        assert_eq!(shown, format!("{task}\n{question}"));
    }
}

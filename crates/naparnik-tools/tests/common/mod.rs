//! Hold an after_tool hook until the test interrupts it.

use async_trait::async_trait;
use naparnik_core::config::HookEvent;
use naparnik_core::hooks::{HookAnswer, HookCall, HookRunner};
use naparnik_core::protocol::Event;
use naparnik_core::tool::ToolContext;

pub struct AfterTool(pub &'static str);

pub const WAITING: &str = "after_tool started";

#[async_trait]
impl HookRunner for AfterTool {
    fn wants(&self, event: HookEvent, tool: Option<&str>) -> bool {
        event == HookEvent::AfterTool && tool == Some(self.0)
    }

    async fn run(&self, _: HookCall, ctx: &ToolContext) -> HookAnswer {
        ctx.emit(Event::Notice {
            message: WAITING.into(),
        });
        std::future::pending().await
    }
}

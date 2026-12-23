//! Texts about the MCP servers (`naparnik mcp list`, `/mcp`, `doctor`, session start).

pub const MCP_NONE: &str = "Серверы MCP не настроены (раздел [mcp_servers] в config.toml).";
pub const MCP_SERVERS: &str = "Серверы MCP:";
pub const MCP_TOOLS: &str = "инструментов:";
pub const MCP_SHORTENED: &str = "имя слишком длинное для API, модель получает короткое:";
pub const MCP_DEFINITIONS: &str = "Описания инструментов MCP, символов:";
pub const MCP_DEFINITIONS_TOO_BIG: &str = "Внимание: описания инструментов MCP больше";
pub const MCP_DEFINITIONS_TOO_BIG_HINT: &str = "символов. Они уходят в каждый запрос и занимают \
     контекст; оставьте нужные через tools_allow / tools_deny.";
/// While the session waits for its MCP servers.
pub fn mcp_starting(names: &str) -> String {
    format!("Запускаю серверы MCP: {names}…")
}
/// The start of the servers waits for the sandbox of Windows.
pub const MCP_WAITS_FOR_RIGHTS: &str = "Серверы MCP ждут: песочница Windows раздаёт права на файлы. \
     В большом каталоге первый раз это занимает время";

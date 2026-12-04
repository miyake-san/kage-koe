//! Servidor MCP (Model Context Protocol) embutido + API local compatível com OpenAI.
//!
//! Expõe busca em transcrições, geração de resumos e síntese do Voice Studio para
//! agentes externos (Antigravity, Claude Desktop, Cursor, scripts locais).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LocalApiConfig {
    pub bind_addr: String,
    pub enable_mcp_stdio: bool,
    pub enable_openai_compat_http: bool,
}

impl Default for LocalApiConfig {
    fn default() -> Self {
        Self {
            bind_addr: "127.0.0.1:17495".to_string(),
            enable_mcp_stdio: true,
            enable_openai_compat_http: true,
        }
    }
}

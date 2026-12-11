//! What ccsight builds from the aggregated sessions and keeps or reports
//! outside them: the full-text index, the message mirror, and the MCP server
//! status that compares configuration with use.

pub mod mcp_config;
pub mod message_export;
pub mod search_index;

pub use mcp_config::{McpServerStatus, compute_mcp_status, stale_reference};
pub use search_index::SearchIndex;

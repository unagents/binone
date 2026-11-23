//! Operations binone needs that openspec-mcp (the pinned commit) cannot do.
//! They return `OpenspecError::Unsupported`, never an empty or "done" result.
//!
//! At the pinned commit openspec-mcp exposes three tools only: `list`, `new`,
//! `status` (server/mcp/tools). Its README lists the gaps: schema is fixed to
//! `spec-driven`, artifact registration is not implemented, no store versioning
//! (rows carry an mtime only), and no link with bantou.

use crate::error::OpenspecError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    /// Fetch the schema (steps) a request names.
    SchemaGet,
    /// Register a custom schema.
    SchemaRegister,
    /// Fetch an artifact's instruction (`openspec instructions`).
    InstructionGet,
    /// Register an artifact (`proposal.md`, `tasks.md`, ...) into a change.
    ArtifactRegister,
    /// Read a submitted artifact.
    ArtifactGet,
    /// Identify the version of a change / artifact (for approval of a given version).
    VersionIdentify,
    /// Register / read the request <-> conversation identifier link.
    ConversationLinkRegister,
    ConversationLinkGet,
}

impl Operation {
    pub fn name(self) -> &'static str {
        match self {
            Self::SchemaGet => "schema_get",
            Self::SchemaRegister => "schema_register",
            Self::InstructionGet => "instruction_get",
            Self::ArtifactRegister => "artifact_register",
            Self::ArtifactGet => "artifact_get",
            Self::VersionIdentify => "version_identify",
            Self::ConversationLinkRegister => "conversation_link_register",
            Self::ConversationLinkGet => "conversation_link_get",
        }
    }

    /// What openspec-mcp lacks for this operation.
    pub fn missing(self) -> &'static str {
        match self {
            Self::SchemaGet => "custom schema support (config/schema are fixed to spec-driven; no tool returns a schema)",
            Self::SchemaRegister => "custom schema support (schema is fixed to spec-driven; no tool to register one)",
            Self::InstructionGet => "an instruction tool (only list/new/status are exposed as MCP tools)",
            Self::ArtifactRegister => "an artifact registration entry (README: not implemented)",
            Self::ArtifactGet => "an artifact read tool (no tool returns artifact bodies)",
            Self::VersionIdentify => "version identification (store rows carry an mtime only)",
            Self::ConversationLinkRegister => "a request/conversation-id link (neither tool nor storage exists)",
            Self::ConversationLinkGet => "a request/conversation-id link (neither tool nor storage exists)",
        }
    }

    pub fn error(self) -> OpenspecError {
        OpenspecError::Unsupported {
            operation: self.name(),
            missing: self.missing(),
        }
    }
}

/// Every unsupported operation with its missing piece (the list in the README).
pub const UNSUPPORTED_OPERATIONS: [Operation; 8] = [
    Operation::SchemaGet,
    Operation::SchemaRegister,
    Operation::InstructionGet,
    Operation::ArtifactRegister,
    Operation::ArtifactGet,
    Operation::VersionIdentify,
    Operation::ConversationLinkRegister,
    Operation::ConversationLinkGet,
];

//! Tool names coming from a server.

/// Starts the name of every tool that comes from a server, which is what keeps
/// one from colliding with a built-in tool.
pub const WIRE_PREFIX: &str = "mcp__";

/// The longest tool name the OpenAI protocols accept.
pub const MAX_WIRE_NAME: usize = 64;

/// The name a server's tool is sent under. Characters a tool name may not
/// carry become underscores. None when the name does not fit.
pub fn wire_name(server: &str, tool: &str) -> Option<String> {
    let mut b = String::new();
    for c in tool.chars() {
        if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            b.push(c);
        } else {
            b.push('_');
        }
    }
    let name = format!("{}{}__{}", WIRE_PREFIX, server, b);
    if server.is_empty() || b.is_empty() || name.len() > MAX_WIRE_NAME {
        return None;
    }
    Some(name)
}

/// Reports whether a tool name is one a server's tool is sent under.
pub fn is_wire(name: &str) -> bool {
    name.starts_with(WIRE_PREFIX)
}

/// Splits a wire name into its server and tool parts.
pub fn split_wire(name: &str) -> Option<(String, String)> {
    let rest = name.strip_prefix(WIRE_PREFIX)?;
    let (server, tool) = rest.split_once("__")?;
    Some((server.to_string(), tool.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wires_and_checks_names() {
        assert_eq!(
            wire_name("srv", "read file").unwrap(),
            "mcp__srv__read_file"
        );
        assert!(wire_name("", "x").is_none());
        assert!(wire_name("srv", "").is_none());
        assert!(is_wire("mcp__srv__x"));
    }
}

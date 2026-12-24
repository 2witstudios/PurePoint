pub fn default_true() -> bool {
    true
}

pub fn default_agent_type() -> String {
    "claude".to_string()
}

pub fn default_agent() -> String {
    "claude".to_string()
}

pub fn default_worktree_count() -> u32 {
    1
}

pub fn default_quantity() -> u32 {
    1
}

pub fn is_false(b: &bool) -> bool {
    !*b
}

pub fn is_zero(n: &usize) -> bool {
    *n == 0
}

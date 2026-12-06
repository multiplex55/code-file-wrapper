//! Small synthetic project used by the CLI recipe examples.

/// Return a greeting for one caller-supplied name.
pub fn greeting(name: &str) -> String {
    format!("Hello, {name}!")
}

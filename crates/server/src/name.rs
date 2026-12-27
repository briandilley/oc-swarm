const LONGEST: usize = 60;

/// A name an administrator gives to something.
pub struct Name(String);

impl Name {
    pub fn parse(text: &str) -> Result<Self, String> {
        let name = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            Err("Enter a name.".into())
        } else if name.chars().count() > LONGEST {
            Err(format!("Use at most {LONGEST} characters for the name."))
        } else if name.chars().any(char::is_control) {
            Err("Leave control characters out of the name.".into())
        } else {
            Ok(Self(name))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

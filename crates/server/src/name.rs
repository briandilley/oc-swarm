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

    /// For something that the swarm makes by itself.
    pub fn fixed(name: &'static str) -> Self {
        Self(name.into())
    }

    /// Of something that is made again.
    pub fn again(name: String) -> Self {
        Self(name)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Tells a name that is already in use from other database problems.
pub fn name_taken<T>(result: sqlx::Result<T>) -> sqlx::Result<bool> {
    match result {
        Ok(_) => Ok(false),
        Err(sqlx::Error::Database(error)) if error.is_unique_violation() => Ok(true),
        Err(error) => Err(error),
    }
}

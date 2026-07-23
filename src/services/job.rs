#[derive(Debug, Clone)]
pub struct MailJob {
    pub id: i64,
    pub to: String,
    pub from: String,
    pub subject: String,
    pub template: String,
    pub vars: Vec<(String, String)>,
    pub body: Option<String>,
    pub attempts: u8,
}

#[derive(Debug, Clone)]
pub struct FailEntry {
    pub job: MailJob,
    pub retries: u8,
    pub last_error: String,
}

impl FailEntry {
    pub fn retries(&self) -> u8 {
        self.retries
    }
}

#[derive(Debug)]
pub enum JobOutcome {
    Sent { id: i64 },
    Failed { job: MailJob, error: String },
}

impl MailJob {
    pub fn var_pairs(&self) -> Vec<(&str, &str)> {
        self.vars.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }
}

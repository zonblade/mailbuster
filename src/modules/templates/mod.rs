use include_dir::{include_dir, Dir};

static TEMPLATES: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/templates");

pub fn render(name: &str, vars: &[(&str, &str)]) -> Result<String, String> {
    let file = TEMPLATES
        .get_file(name)
        .ok_or_else(|| format!("missing template: {name}"))?;
    let mut out = file
        .contents_utf8()
        .ok_or_else(|| format!("template not utf8: {name}"))?
        .to_string();
    for (k, v) in vars {
        out = out.replace(&format!("{{{{{k}}}}}"), v);
    }
    Ok(out)
}

pub fn list_templates() -> Vec<&'static str> {
    TEMPLATES
        .files()
        .filter_map(|f| f.path().file_name()?.to_str())
        .collect()
}

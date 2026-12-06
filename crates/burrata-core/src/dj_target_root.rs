use url::Url;

pub fn target_root(value: &str) -> Result<Option<Url>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(None);
    }
    let error = || {
        "Enter an absolute file URL for the DJ music folder, such as file:///D:/Music".to_owned()
    };
    let mut root = Url::parse(value).map_err(|_| error())?;
    if root.scheme() != "file"
        || root.cannot_be_a_base()
        || !root.path().starts_with('/')
        || root.query().is_some()
        || root.fragment().is_some()
    {
        return Err(error());
    }
    let mut path = root.path_segments_mut().map_err(|_| error())?;
    path.pop_if_empty().push("");
    drop(path);
    Ok(Some(root))
}

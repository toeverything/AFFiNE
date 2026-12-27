use blocksuite_playground_doc::{DocError, DocResult, session::PageDocSession};
use y_octo::{Any, SessionReadValue, SessionValue, TypePath, TypeTarget};

pub(super) fn database_field(block_id: &str, field: &str) -> TypeTarget {
    TypeTarget::Path(TypePath::root("blocks").key(block_id).key(field))
}

pub(super) fn field(
    page: &PageDocSession,
    value: &SessionReadValue,
    key: &str,
) -> DocResult<Option<SessionReadValue>> {
    match value {
        SessionReadValue::Map(id) => Ok(page
            .inner()
            .get_map_value(&TypeTarget::Identity(id.clone()), key)?),
        SessionReadValue::Any(Any::Object(entries)) => {
            Ok(entries.get(key).cloned().map(SessionReadValue::Any))
        }
        _ => Ok(None),
    }
}

pub(super) fn find_entry(
    page: &PageDocSession,
    items: &[SessionReadValue],
    id: &str,
) -> DocResult<Option<usize>> {
    for (index, item) in items.iter().enumerate() {
        if matches!(field(page, item, "id")?, Some(SessionReadValue::Any(Any::String(key))) if key == id)
        {
            return Ok(Some(index));
        }
    }
    Ok(None)
}

pub(super) fn copy_value(
    page: &PageDocSession,
    value: SessionReadValue,
) -> DocResult<SessionValue> {
    Ok(match value {
        SessionReadValue::Any(value) => SessionValue::Any(value),
        SessionReadValue::Text(id) => {
            SessionValue::Text(page.inner().read_text_delta(&TypeTarget::Identity(id))?)
        }
        SessionReadValue::Array(id) => SessionValue::Array(
            page.inner()
                .read_array(&TypeTarget::Identity(id))?
                .into_iter()
                .map(|item| copy_value(page, item))
                .collect::<DocResult<_>>()?,
        ),
        SessionReadValue::Map(id) => SessionValue::Map(
            page.inner()
                .read_map(&TypeTarget::Identity(id))?
                .into_iter()
                .map(|(key, value)| Ok((key, copy_value(page, value)?)))
                .collect::<DocResult<_>>()?,
        ),
        _ => return Err(DocError::InvalidState("Unsupported database value".into())),
    })
}

pub(super) fn set_entry_field(
    page: &mut PageDocSession,
    array: &TypeTarget,
    index: usize,
    entry: &SessionReadValue,
    key: &str,
    value: SessionValue,
) -> DocResult<()> {
    match entry {
        SessionReadValue::Map(id) => {
            page.inner_mut()
                .map_set(&TypeTarget::Identity(id.clone()), key.to_string(), value)?;
        }
        SessionReadValue::Any(Any::Object(entries)) => {
            let mut entries: Vec<_> = entries
                .iter()
                .filter(|(name, _)| name.as_str() != key)
                .map(|(name, value)| (name.clone(), SessionValue::Any(value.clone())))
                .collect();
            entries.push((key.to_string(), value));
            page.inner_mut().array_remove(array, index as u64, 1)?;
            page.inner_mut()
                .array_insert(array, index as u64, vec![SessionValue::Map(entries)])?;
        }
        _ => {}
    }
    Ok(())
}

/// Update one nested view field. Keep a shared map's identity and the fields a peer can edit.
pub(super) fn set_view_nested_field(
    page: &mut PageDocSession,
    block_id: &str,
    view_id: &str,
    object: &str,
    key: &str,
    value: SessionValue,
) -> DocResult<()> {
    let views = database_field(block_id, "prop:views");
    let entries = page.inner().read_array(&views)?;
    let Some(index) = find_entry(page, &entries, view_id)? else {
        return Ok(());
    };
    let mut fields = match field(page, &entries[index], object)? {
        Some(SessionReadValue::Map(id)) => {
            page.inner_mut()
                .map_set(&TypeTarget::Identity(id), key.to_string(), value)?;
            return Ok(());
        }
        Some(SessionReadValue::Any(Any::Object(fields))) => fields
            .into_iter()
            .filter(|(name, _)| name != key)
            .map(|(name, value)| (name, SessionValue::Any(value)))
            .collect::<Vec<_>>(),
        _ => Vec::new(),
    };
    fields.push((key.into(), value));
    set_entry_field(
        page,
        &views,
        index,
        &entries[index],
        object,
        SessionValue::Map(fields),
    )
}

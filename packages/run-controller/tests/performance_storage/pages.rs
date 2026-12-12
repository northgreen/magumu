//! Fixed-view history and entity page validation through managed clients.
use super::{
    fixture,
    report::{Result, Samples, timed_async},
};
use magumu_run_controller::Snapshot;
use magumu_session_api::{
    components::{entities, history},
    entity_query::EntityView,
    history::*,
};

fn budget() -> PageBudget {
    PageBudget {
        items: 16,
        bytes: fixture::PAGE,
    }
}

pub(super) struct VerifiedDirectory {
    first: MessageMetadata,
    last: MessageMetadata,
    after_ordinal: u64,
}

pub(super) async fn verify_directory(
    client: &history::Client,
    view: &FrozenView,
    snapshot: &Snapshot,
    scale: usize,
) -> Result<VerifiedDirectory> {
    let sources = &snapshot.sessions[&2].recovery.sources;
    assert_eq!(sources.len(), scale);
    let mut cursor: Option<MetadataCursor> = None;
    let mut first = None;
    let mut count = 0;
    loop {
        let page = client
            .directory(view.clone(), cursor.clone(), budget())
            .await??;
        check_metadata(&page)?;
        let last = page.items.last().ok_or("empty history directory page")?;
        first.get_or_insert_with(|| page.items[0].clone());
        for item in &page.items {
            assert_eq!(item.ordinal, count as u64);
            let expected = sources.get(count).ok_or("extra history source")?;
            assert_eq!(item.source, expected.reference);
            assert_eq!(item.entity_version, 1);
            count += 1;
        }
        let Some(next) = page.next else {
            assert_eq!(count, scale);
            return Ok(VerifiedDirectory {
                first: first.ok_or("first history metadata missing")?,
                last: last.clone(),
                after_ordinal: cursor
                    .ok_or("tail history cursor missing")?
                    .after_ordinal,
            });
        };
        assert_eq!(&next.view, view);
        assert_eq!(next.after_ordinal, last.ordinal);
        cursor = Some(next);
    }
}

fn check_metadata(page: &MetadataPage) -> Result<()> {
    assert!(page.items.len() <= 16 && page.bytes <= fixture::PAGE);
    let bytes = page
        .items
        .iter()
        .map(fixture::json_bytes)
        .collect::<Result<Vec<_>>>()?
        .into_iter()
        .sum::<usize>();
    assert_eq!(page.bytes, bytes);
    Ok(())
}

fn check_endpoint(actual: &MessageMetadata, expected: &MessageMetadata) {
    assert_eq!(actual.ordinal, expected.ordinal);
    assert_eq!(actual.source, expected.source);
    assert_eq!(actual.entity_version, expected.entity_version);
    assert_eq!(actual.created_at, expected.created_at);
}

async fn history_pages(
    client: &history::Client,
    view: &FrozenView,
    verified: &VerifiedDirectory,
    scale: usize,
    samples: &mut Samples,
) -> Result<(u64, u64)> {
    let tail = MetadataCursor {
        view: view.clone(),
        after_ordinal: verified.after_ordinal,
    };
    let mut messages = [0; 2];
    for (index, (id, cursor)) in
        [("directory_first", None), ("directory_last", Some(tail))]
            .into_iter()
            .enumerate()
    {
        let input = view.clone();
        let (ns, result) =
            timed_async(client.directory(input, cursor, budget())).await;
        let page = result??;
        check_metadata(&page)?;
        assert!(!page.items.is_empty());
        let endpoint = if index == 0 {
            check_endpoint(&page.items[0], &verified.first);
            &page.items[0]
        } else {
            assert_eq!(page.items[0].ordinal, verified.after_ordinal + 1);
            let last = page.items.last().unwrap();
            check_endpoint(last, &verified.last);
            assert!(page.next.is_none());
            last
        };
        messages[index] = endpoint.source.message;
        samples.time(
            scale,
            id,
            "managed frozen history directory; 16 items/8KiB budget",
            ns,
        );
        samples.bytes(scale, &format!("{id}_bytes"), page.bytes);
        samples.count(scale, &format!("{id}_items"), page.items.len());
    }
    Ok((messages[0], messages[1]))
}

pub(super) async fn observe(
    history: &history::Client,
    entities: &entities::Client,
    frozen: &FrozenView,
    entity_view: &EntityView,
    verified: &VerifiedDirectory,
    scale: usize,
    samples: &mut Samples,
) -> Result<u64> {
    let (first, last) =
        history_pages(history, frozen, verified, scale, samples).await?;
    body_page(history, frozen, first, b'a', "body_first", scale, samples)
        .await?;
    body_page(history, frozen, last, b'z', "body_last", scale, samples).await?;
    entity_page(entities, entity_view, scale, samples).await?;
    Ok(last)
}

#[allow(clippy::too_many_arguments)]
async fn body_page(
    client: &history::Client,
    view: &FrozenView,
    message: u64,
    byte: u8,
    id: &str,
    scale: usize,
    samples: &mut Samples,
) -> Result<()> {
    let input = view.clone();
    let (ns, result) = timed_async(client.read(
        input,
        message,
        BodyField::Content,
        None,
        budget(),
    ))
    .await;
    let page = result??;
    assert_eq!(page.bytes.len(), fixture::PAGE);
    assert!(page.bytes.iter().all(|value| *value == byte));
    assert!(page.next.is_none());
    samples.time(
        scale,
        id,
        "managed 8KiB Content page of first/last historical message",
        ns,
    );
    samples.bytes(scale, &format!("{id}_bytes"), page.bytes.len());
    samples.count(scale, &format!("{id}_pages"), 1);
    Ok(())
}

pub(super) async fn verify_entities(
    client: &entities::Client,
    view: &EntityView,
    scale: usize,
) -> Result<()> {
    let mut cursor = None;
    let mut count = 0;
    loop {
        let page = client
            .directory(view.clone(), "mail".into(), "".into(), cursor, budget())
            .await??;
        assert!(!page.items.is_empty());
        for item in page.items {
            assert_eq!(item.key.namespace, "mail");
            assert_eq!(item.key.key, format!("{count:020}"));
            count += 1;
        }
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(count, scale);
    Ok(())
}

async fn entity_page(
    client: &entities::Client,
    view: &EntityView,
    scale: usize,
    samples: &mut Samples,
) -> Result<()> {
    let input = view.clone();
    let namespace = "mail".into();
    let owner = String::new();
    let (ns, result) =
        timed_async(client.directory(input, namespace, owner, None, budget()))
            .await;
    let page = result??;
    assert_eq!(page.items.len(), 16);
    assert!(page.bytes <= fixture::PAGE);
    for (ordinal, item) in page.items.iter().enumerate() {
        assert_eq!(item.key.namespace, "mail");
        assert_eq!(item.key.key, format!("{ordinal:020}"));
    }
    assert_eq!(
        page.bytes,
        page.items
            .iter()
            .map(fixture::json_bytes)
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .sum::<usize>()
    );
    samples.time(
        scale,
        "entity_directory",
        "managed fixed-root Mail metadata DTO page",
        ns,
    );
    samples.bytes(scale, "entity_directory_bytes", page.bytes);
    samples.count(scale, "entity_directory_items", page.items.len());
    let key = page.items[0].key.clone();
    let input = view.clone();
    let (ns, result) =
        timed_async(client.read(input, key, None, budget())).await;
    let body = result??;
    assert!(body.next.is_none());
    let decoded: magumu_run_controller::Mail =
        serde_json::from_slice(&body.bytes)?;
    assert_eq!(decoded.id, 10);
    assert_eq!(
        decoded.text,
        format!("seed={};entity=000000", fixture::SEED)
    );
    samples.time(
        scale,
        "entity_read",
        "managed fixed-root Mail JSON body DTO page",
        ns,
    );
    samples.bytes(scale, "entity_read_bytes", body.bytes.len());
    samples.count(scale, "entity_read_items", 1);
    Ok(())
}

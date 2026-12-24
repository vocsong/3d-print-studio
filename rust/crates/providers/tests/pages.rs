//! Links and notes, compared with what the Python version makes of them.

use studio_core::Store;
use studio_providers::{
    Notes, Page, Site,
    bookmarks::{add_bookmark, bookmarks, delete_bookmark, set_bookmark},
};
use studio_reference::links;

/// What Python calls a site.
fn id(site: Site) -> &'static str {
    match site {
        Site::MakerWorld => "makerworld",
        Site::Printables => "printables",
        Site::Thingiverse => "thingiverse",
        Site::Cults3d => "cults3d",
        Site::MyMiniFactory => "myminifactory",
        Site::Thangs => "thangs",
    }
}

#[test]
fn the_same_links_lead_to_a_model() {
    let links = links().unwrap().links;
    let mut sites = Vec::new();
    for (link, expected) in &links {
        let page = Page::read(link);
        let found = page.as_ref().map_or_else(Default::default, |page| {
            serde_json::json!({
                "provider": id(page.site),
                "sourceId": page.id,
                "canonicalUrl": page.url(),
            })
        });
        assert_eq!(found, *expected, "{link}");
        if let Some(page) = page {
            // The link that's kept is read again later.
            assert_eq!(Page::read(page.url()).as_ref(), Some(&page));
            sites.push(page.site);
        }
    }
    assert!(links.len() > sites.len() * 2);
    for site in Site::ALL {
        assert!(sites.contains(&site), "{}", site.name());
    }
}

#[test]
fn notes_are_plain_words() {
    let texts = links().unwrap().texts;
    assert!(texts.len() > 30);
    for (text, [title, evidence]) in texts {
        let all = Some(text.clone());
        let notes = Notes {
            title: all.clone(),
            creator: all.clone(),
            licence: all.clone(),
            evidence: all,
        };
        let cleaned = notes.cleaned();
        assert_eq!(cleaned.title, title, "{text:?}");
        assert_eq!((&cleaned.creator, &cleaned.licence), (&title, &title));
        assert_eq!(cleaned.evidence, evidence, "{text:?}");
        assert_eq!(cleaned.cleaned().title, title);
    }
}

fn page(link: &str) -> Page {
    Page::read(link).unwrap()
}

#[test]
fn a_page_is_kept_once_until_somebody_deletes_it() {
    let folder = tempfile::tempdir().unwrap();
    let open = || Store::open(folder.path()).unwrap();
    let store = open();
    let notes = |title: &str| Notes {
        title: Some(title.to_owned()),
        ..Notes::default()
    };
    let add = |link: &str, title: &str| {
        let (page, notes) = (page(link), notes(title));
        store.save(|c| add_bookmark(c, &page, &notes)).unwrap()
    };
    let clip = add("https://makerworld.com/de/models/7-clip", "Clip");
    let lid = add("https://www.printables.com/model/7", " A  lid ");
    // The same number at another site is another model, and the first title stays.
    assert_eq!(add("https://makerworld.com/en/models/7", "Other"), clip);
    let all = |store: &Store| -> Vec<_> {
        let all = bookmarks(store).unwrap().into_iter();
        let one = |one: studio_core::Record<studio_providers::bookmarks::Bookmark>| {
            (one.id, one.body.notes.title.unwrap_or_default())
        };
        all.map(one).collect()
    };
    let (clip, lid) = ((clip, "Clip".to_owned()), (lid, "A lid".to_owned()));
    assert_eq!(all(&store), [lid.clone(), clip.clone()]);

    let better = Notes {
        creator: Some("Somebody https://example.org".to_owned()),
        evidence: Some("https://printables.com/model/7/files".to_owned()),
        ..notes("Clip")
    };
    std::thread::sleep(std::time::Duration::from_millis(5));
    store.save(|c| set_bookmark(c, clip.0, &better)).unwrap();
    drop(store);
    let store = open();
    assert_eq!(all(&store), [clip.clone(), lid.clone()]);
    let first = &bookmarks(&store).unwrap()[0];
    assert_eq!(first.body.notes.creator.as_deref(), Some("Somebody"));
    let evidence = first.body.notes.evidence.as_deref();
    assert_eq!(evidence, Some("https://www.printables.com/model/7"));
    // Nothing new, so it isn't the last changed one.
    let old = notes("A lid");
    store.save(|c| set_bookmark(c, lid.0, &old)).unwrap();
    assert_eq!(all(&store)[0], clip);

    store.save(|c| delete_bookmark(c, clip.0)).unwrap();
    assert_eq!(all(&store), [lid]);
    assert!(store.save(|c| delete_bookmark(c, clip.0)).is_err());
    assert!(store.save(|c| set_bookmark(c, clip.0, &old)).is_err());
}

use serde_json::json;
use studio_core::{Details, Error, Filter, ProjectId, Store};

fn add(store: &Store, title: &str) -> ProjectId {
    let add = store.save(|changes| changes.create_project(title, &json!({}), &json!({})));
    add.unwrap()
}

fn details(title: &str, collection: Option<&str>, tags: &[&str]) -> Details {
    Details {
        title: title.to_owned(),
        collection: collection.map(str::to_owned),
        tags: tags.iter().map(|tag| (*tag).to_owned()).collect(),
    }
}

fn titles(store: &Store, filter: &Filter) -> Vec<String> {
    let shelf = store.library(filter, 1000).unwrap();
    assert!(!shelf.more);
    shelf.projects.into_iter().map(|p| p.title).collect()
}

#[test]
fn details_are_tidied_and_never_overwrite_a_newer_change() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    let id = add(&store, "  Bracket ");
    let project = store.project(id).unwrap();
    assert_eq!(
        (project.title.as_str(), project.details_version),
        ("Bracket", 1)
    );

    let change = details(" Wall bracket ", Some("  "), &["b", " a ", "", "b"]);
    let saved = store.save(|c| c.set_details(id, 1, &change)).unwrap();
    assert_eq!(saved, store.project(id).unwrap());
    assert_eq!(
        (
            saved.title.as_str(),
            saved.collection,
            saved.details_version
        ),
        ("Wall bracket", None, 2)
    );
    assert_eq!(saved.tags, ["a", "b"]);
    // Filing isn't an edit, so there's nothing to undo.
    assert_eq!(saved.current_revision, 1);

    let late = store.save(|c| c.set_details(id, 1, &details("Late", None, &[])));
    assert!(matches!(
        late,
        Err(Error::Stale {
            expected: 1,
            current: 2
        })
    ));
    let missing = store.save(|c| c.set_details(ProjectId(99), 1, &details("X", None, &[])));
    assert!(matches!(missing, Err(Error::NotFound(_))));

    let many: Vec<_> = (0..33).map(|n| n.to_string()).collect();
    let many: Vec<_> = many.iter().map(String::as_str).collect();
    // Letters outside the usual set still count as one each.
    let (title, tag) = ("𝒜".repeat(120), "𝒜".repeat(40));
    let most = details(
        &title,
        Some(&title),
        &[&[tag.as_str()], &many[..31]].concat(),
    );
    store.save(|c| c.set_details(id, 2, &most)).unwrap();
    for bad in [
        details("  ", None, &[]),
        details("a\nb", None, &[]),
        details(&"x".repeat(121), None, &[]),
        details("x", Some(&"x".repeat(121)), &[]),
        details("x", None, &[&"x".repeat(41)]),
        details("x", None, &many),
    ] {
        let saved = store.save(|c| c.set_details(id, 3, &bad));
        assert!(matches!(saved, Err(Error::Invalid(_))), "{bad:?}");
    }
    assert_eq!(store.project(id).unwrap().title, title);
    let blank = store.save(|c| c.create_project(" ", &json!({}), &json!({})));
    assert!(matches!(blank, Err(Error::Invalid(_))));
}

#[test]
fn the_library_finds_projects_by_text_collection_and_tag() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    for (title, collection, tags) in [
        ("Wall Bracket", Some("Garage"), &["metal", "wall"][..]),
        ("Vase", Some("Garden"), &["Gift"]),
        ("ÉCLAIR Cutter", None, &[]),
    ] {
        let id = add(&store, title);
        store
            .save(|c| c.set_details(id, 1, &details(title, collection, tags)))
            .unwrap();
    }
    let text = |text: &str| Filter {
        text: text.to_owned(),
        ..Filter::default()
    };
    assert_eq!(
        titles(&store, &Filter::default()),
        ["ÉCLAIR Cutter", "Vase", "Wall Bracket"]
    );
    assert_eq!(titles(&store, &text(" bracket ")), ["Wall Bracket"]);
    assert_eq!(titles(&store, &text("gar")), ["Vase", "Wall Bracket"]);
    assert_eq!(titles(&store, &text("gift")), ["Vase"]);
    assert_eq!(titles(&store, &text("éclair")), ["ÉCLAIR Cutter"]);
    assert_eq!(titles(&store, &text("%")), [""; 0]);
    // Text has to be within one field.
    assert_eq!(titles(&store, &text("bracket garage")), [""; 0]);
    for (title, search) in [
        ("Straße", "STRASSE"),
        ("STRAẞE", "straße"),
        ("Strasse", "STRAẞE"),
        ("ΟΔΟΣ", "οδος"),
        ("οδός", "ΟΔΌΣ"),
    ] {
        let id = add(&store, title);
        assert_eq!(titles(&store, &text(search)), [title], "{search}");
        let hide = details("Other", None, &[]);
        store.save(|c| c.set_details(id, 1, &hide)).unwrap();
    }
    let in_garage = Filter {
        collection: Some("Garage".to_owned()),
        ..Filter::default()
    };
    assert_eq!(titles(&store, &in_garage), ["Wall Bracket"]);
    let tagged = |tag: &str| Filter {
        tag: Some(tag.to_owned()),
        ..text("wall")
    };
    assert_eq!(titles(&store, &tagged("metal")), ["Wall Bracket"]);
    // A filter takes whole tags, exactly as they were typed.
    assert_eq!(titles(&store, &tagged("met")), [""; 0]);
    assert_eq!(titles(&store, &tagged("Gift")), [""; 0]);

    let labels = store.labels().unwrap();
    assert_eq!(labels.collections, ["Garage", "Garden"]);
    assert_eq!(labels.tags, ["Gift", "metal", "wall"]);

    // A change moves a project to the front.
    let bracket = store
        .library(&text("bracket"), 1)
        .unwrap()
        .projects
        .remove(0);
    store
        .save(|c| c.revise(bracket.id, 1, &json!({}), &json!({})))
        .unwrap();
    assert_eq!(titles(&store, &Filter::default())[0], "Wall Bracket");
}

#[test]
fn a_shelf_says_if_older_projects_match_too() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(folder.path()).unwrap();
    for number in 0..60 {
        add(&store, if number == 0 { "Oldest" } else { "Part" });
    }
    let shelf = |text: &str, limit| {
        let filter = Filter {
            text: text.to_owned(),
            ..Filter::default()
        };
        let shelf = store.library(&filter, limit).unwrap();
        (shelf.projects.len(), shelf.more)
    };
    assert_eq!(shelf("", 48), (48, true));
    assert_eq!(shelf("", 60), (60, false));
    assert_eq!(shelf("part", 59), (59, false));
    assert_eq!(shelf("oldest", 1), (1, false));
}

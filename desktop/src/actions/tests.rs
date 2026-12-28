use std::collections::HashSet;

use super::*;

#[test]
fn action_metadata_and_key_contexts_are_unambiguous() {
    let mut ids = HashSet::new();
    let mut bindings = HashSet::new();
    for action in TABLE {
        assert!(ids.insert(action.id));
        assert!(!action.label.trim().is_empty());
        assert!(
            gpui::AssetSource::load(&crate::Icons, action.icon)
                .unwrap()
                .is_some(),
            "missing icon for {}",
            action.label,
        );
        for key in action.keys {
            assert!(bindings.insert((action.context, key)), "duplicate {key}");
        }
    }
}

#[test]
fn native_actions_preserve_existing_menus_and_install_once() {
    let menus = vec![
        Menu::new("Parley")
            .items([MenuItem::action("Original", NextControl)])
            .owned(),
        Menu::new("Window").owned(),
    ];
    let menus = with_action_menu(menus).unwrap();
    assert_eq!(
        menus
            .iter()
            .map(|menu| menu.name.as_str())
            .collect::<Vec<_>>(),
        ["Parley", "Actions", "Window"]
    );
    assert_eq!(menus[0].items.len(), 1);
    assert!(
        menus[1]
            .items
            .iter()
            .any(|item| matches!(item, MenuItem::Action { name, .. } if name == "Command palette"))
    );
    assert!(with_action_menu(menus.into_iter().map(Menu::owned).collect()).is_none());
    assert!(
        TABLE
            .iter()
            .flat_map(|action| action.keys)
            .all(|key| !matches!(
                *key,
                "secondary-q" | "secondary-h" | "alt-secondary-h" | "secondary-w"
            ))
    );
}

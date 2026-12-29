//! The web app has a text for every key that a connector names. The keys are listed in a file of the
//! web app, whose check of the texts requires English and Vietnamese for each of them.

use std::{collections::BTreeSet, path::PathBuf, sync::Arc};

use data2dash_runner::{
    connectors::built_in,
    files::Files,
    launcher::{Launcher, UserSwitch},
    layout::DataLayout,
    projects::ProjectRegistry,
    worker::Worker,
};

const LIST: &str = "../../apps/web/src/features/sources/i18n/connector-keys.json";

#[test]
fn the_web_app_lists_every_text_key_of_the_connectors() {
    let folder = std::env::temp_dir().join(format!("d2d-connector-texts-{}", uuid::Uuid::now_v7()));
    let layout = DataLayout::init(&folder, None).unwrap();
    let projects = Arc::new(ProjectRegistry::open(&layout, None).unwrap());
    let worker = Arc::new(Worker::new(Launcher::new(
        layout.clone(),
        UserSwitch::CurrentUser,
    )));
    let files = Arc::new(Files::new(layout, projects, worker));

    let mut keys = BTreeSet::new();
    for connector in built_in(&files).descriptors() {
        keys.insert(connector.display_name_key);
        keys.insert(connector.description_key);
        for field in connector.fields {
            keys.insert(field.label_key);
            keys.extend(field.help_key);
            keys.extend(field.options.into_iter().map(|option| option.label_key));
        }
        keys.extend(connector.presets.into_iter().map(|preset| preset.label_key));
    }
    std::fs::remove_dir_all(&folder).unwrap();

    let expected = format!("{}\n", serde_json::to_string_pretty(&keys).unwrap());
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(LIST);
    let listed = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        listed == expected,
        "apps/web/src/features/sources/i18n/connector-keys.json must be:\n{expected}"
    );
}

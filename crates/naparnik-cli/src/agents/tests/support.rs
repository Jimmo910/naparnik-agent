//! Objects on vendor support: the question comes from the agent, once for the whole session.

#![cfg(test)]

use super::code::{calls, coder, git, repository, write};
use super::*;

const CONFIGURATION: &str = "00000000-0000-4000-8000-000000000001";
const CATALOG: &str = "00000000-0000-4000-8000-000000000002";

const EDITABLE: &str = "00000000-0000-4000-8000-000000000003";

/// A module of the locked object of [`locked_dump`].
pub(super) const MODULE: &str = "Catalogs/Goods/Ext/ObjectModule.bsl";
/// A module of its editable one.
const EDITABLE_MODULE: &str = "Catalogs/Stores/Ext/ObjectModule.bsl";

/// Commits a dump whose catalog `Goods` is locked and `Stores` editable to the repository at `root`.
pub(super) fn locked_dump(root: &std::path::Path) {
    std::fs::create_dir_all(root.join("Ext")).unwrap();
    std::fs::create_dir_all(root.join("Catalogs")).unwrap();
    for (dir, name, class, id) in [
        ("", "Configuration", "Configuration", CONFIGURATION),
        ("Catalogs", "Goods", "Catalog", CATALOG),
        ("Catalogs", "Stores", "Catalog", EDITABLE),
    ] {
        let text = format!(
            "<MetaDataObject><{class} uuid=\"{id}\"><Properties><Name>{name}</Name></Properties>\
             </{class}></MetaDataObject>"
        );
        std::fs::write(root.join(dir).join(format!("{name}.xml")), text).unwrap();
    }
    let support = format!(
        "{{6,0,1,{CATALOG},0,{CATALOG},\"1\",\"V\",\"N\",3,1,0,{CONFIGURATION},0,0,{CATALOG},\
         1,0,{EDITABLE},0,0,0,1,0,0,0,1,0,1,0,1,1,1,1}}"
    );
    std::fs::write(root.join("Ext/ParentConfigurations.bin"), support).unwrap();
    git(root, &["add", "Ext", "Catalogs", "Configuration.xml"]);
    git(root, &["commit", "-q", "-m", "dump"]);
}

#[tokio::test]
async fn an_agent_asks_about_a_locked_object_and_its_patch_does_not_ask_again() {
    let tmp = repository();
    locked_dump(&tmp.path().join("proj"));
    let apply = call("p1", "apply_agent_patch", &json!({"agent": "agent-1"}));
    let fake = Fake::new(vec![
        (
            PARENT,
            vec![
                calls(vec![coder("c1", "task-1")]),
                calls(vec![apply]),
                say("Итог."),
            ],
        ),
        (
            "task-1",
            vec![
                // Nobody is asked about the editable one: the one question is about the other.
                calls(vec![write("w1", EDITABLE_MODULE, "y\n")]),
                calls(vec![write("w2", MODULE, "x\n")]),
                say("Сделал."),
            ],
        ),
    ]);
    // Neither full-auto nor the consent to agents without questions covers it.
    let options = Options {
        consent: Some(AgentConsent::WithoutSandbox),
        ..Options::default()
    };
    let mut session = Session::start_in(tmp, fake, &options);
    let asked = session.asked(Decision::Allow).await;
    let why = "объект на поддержке поставщика и на замке: Catalogs/Goods.";
    assert!(asked.reason.contains(why), "{}", asked.reason);
    assert_eq!(asked.risk, Some(Risk::Edit));
    assert_eq!(questions(&session.turn().await), 0);
    for (module, text) in [(MODULE, "x\n"), (EDITABLE_MODULE, "y\n")] {
        let written = std::fs::read_to_string(session.root().join(module)).unwrap();
        assert_eq!(written, text);
    }
}

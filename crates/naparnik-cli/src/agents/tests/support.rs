//! Objects on vendor support: the question comes from the agent, once for the whole session.

#![cfg(test)]

use super::code::{apply, calls, coder, git, repository, write};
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
    write_dump(root);
    git(root, &["add", "Ext", "Catalogs", "Configuration.xml"]);
    git(root, &["commit", "-q", "-m", "dump"]);
}

pub(in crate::agents) fn write_dump(root: &std::path::Path) {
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
    assert_eq!(questions(&session.turn_git().await), 0);
    for (module, text) in [(MODULE, "x\n"), (EDITABLE_MODULE, "y\n")] {
        let written = std::fs::read_to_string(session.root().join(module)).unwrap();
        assert_eq!(written, text);
    }
}

/// One message starts the agent and applies its patch, which is not there yet when the calls are
/// decided. The agent does not see the locks: git does not track the support file.
#[tokio::test]
async fn a_patch_made_by_the_same_message_is_asked_about() {
    for allowed in [false, true] {
        let tmp = repository();
        let root = tmp.path().join("proj");
        write_dump(&root);
        git(&root, &["add", "Catalogs", "Configuration.xml"]);
        git(&root, &["commit", "-q", "-m", "dump"]);
        let both = calls(vec![coder("c1", "task-1"), apply("p1", "agent-1")]);
        let agent = vec![calls(vec![write("w1", MODULE, "x\n")]), say("Сделал.")];
        let fake = Fake::new(vec![(PARENT, vec![both, say("Итог.")]), ("task-1", agent)]);
        let options = Options {
            consent: Some(AgentConsent::WithoutSandbox),
            ..Options::default()
        };
        let mut session = Session::start_in(tmp, fake, &options);
        let (decision, expected) = if allowed {
            (Decision::Allow, ToolStatus::Ok)
        } else {
            (no(), ToolStatus::Rejected)
        };
        let asked = session.asked(decision).await;
        let why = "объект на поддержке поставщика и на замке: Catalogs/Goods.";
        assert!(asked.reason.contains(why), "{}", asked.reason);
        assert!(asked.preview.is_some_and(|diff| diff.contains("+x")));
        assert_eq!(questions(&session.turn_git().await), 0);
        assert_eq!(session.fake.results(PARENT, 0)[1].status, expected);
        assert_eq!(root.join(MODULE).exists(), allowed);
    }
}

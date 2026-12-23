//! The text of `metadata_object` for one object.

use naparnik_core::onec::OnecRoot;
use naparnik_core::onec::support::ObjectSupport;

use super::kinds::Kind;
use super::metadata::{Category, Node};
use super::{FoundObject, label};
use crate::model_text as mt;

/// `support`: the vendor support of the object, if its configuration has one.
pub(super) fn render_object(
    root: &OnecRoot,
    kind: Kind,
    found: &FoundObject,
    support: Option<ObjectSupport>,
) -> String {
    let node = &found.node;
    let mut out = format!("{}.{}", kind.russian, label(&node.name));
    if let Some(synonym) = node.synonym.as_deref().filter(|s| *s != node.name) {
        out.push_str(&format!(" \"{}\"", label(synonym)));
    }
    let adopted = node.belonging.as_deref() == Some("Adopted");
    if adopted {
        out.push(' ');
        out.push_str(mt::ADOPTED);
    }
    out.push('\n');
    out.push_str(&mt::object_source(&root.describe_for_model(), &found.file));
    if let Some(support) = support {
        out.push('\n');
        out.push_str(mt::OBJECT_SUPPORT);
        out.push_str(support.describe_for_model());
    }
    if let Some(comment) = &node.comment {
        out.push('\n');
        out.push_str(mt::OBJECT_COMMENT);
        out.push_str(&label(comment));
    }
    out.push_str(&node.props.text(kind.english, adopted));
    for category in Category::ALL {
        let children: Vec<&Node> = node.of(category).collect();
        if children.is_empty() {
            continue;
        }
        out.push('\n');
        out.push_str(&mt::category_header(category, children.len()));
        for child in children {
            out.push_str("\n  ");
            out.push_str(&child_line(child));
            for column in child.of(Category::Attribute) {
                out.push_str("\n    ");
                out.push_str(&child_line(column));
            }
        }
    }
    if !found.modules.is_empty() {
        out.push('\n');
        out.push_str(mt::MODULES_HEADER);
        for (what, path) in &found.modules {
            out.push_str(&format!("\n  {}: {path}", label(what)));
        }
    }
    out
}

/// `Имя "Синоним": Тип`.
fn child_line(node: &Node) -> String {
    let mut line = label(&node.name);
    if let Some(synonym) = node.synonym.as_deref().filter(|s| *s != node.name) {
        line.push_str(&format!(" \"{}\"", label(synonym)));
    }
    let types = node.type_desc.describe();
    if !types.is_empty() {
        line.push_str(": ");
        line.push_str(&label(&types));
    }
    line
}

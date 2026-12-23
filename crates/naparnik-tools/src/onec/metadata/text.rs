//! The 1C names of the collection types and of a register's record set, the same for both dump
//! formats.

/// `InformationRegisterRecordSet` is `РегистрСведенийНаборЗаписей`.
pub(super) const RECORD_SET: &str = "НаборЗаписей";

/// `ValueTable` -> `ТаблицаЗначений` and the like; `None` for another type.
pub(super) fn collection_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "ValueListType" | "ValueList" => "СписокЗначений",
        "ValueTable" => "ТаблицаЗначений",
        "ValueTree" => "ДеревоЗначений",
        "DynamicList" => "ДинамическийСписок",
        _ => return None,
    })
}

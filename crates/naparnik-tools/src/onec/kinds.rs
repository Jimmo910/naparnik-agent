//! Kinds of metadata objects: English name (Configurator element, EDT `Kind.Name` prefix),
//! Russian name and the directory of the dump.

/// One kind of top-level metadata object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Kind {
    /// `Catalog`: the element in Configurator `ChildObjects`, the prefix in EDT references.
    pub english: &'static str,
    /// `Справочник`.
    pub russian: &'static str,
    /// `Catalogs`: the directory in both dump formats.
    pub dir: &'static str,
}

const fn kind(english: &'static str, russian: &'static str, dir: &'static str) -> Kind {
    Kind {
        english,
        russian,
        dir,
    }
}

/// The kinds the tools know, in the order `metadata_list` shows them.
pub const KINDS: &[Kind] = &[
    kind("Subsystem", "Подсистема", "Subsystems"),
    kind("CommonModule", "ОбщийМодуль", "CommonModules"),
    kind("SessionParameter", "ПараметрСеанса", "SessionParameters"),
    kind("Role", "Роль", "Roles"),
    kind("CommonAttribute", "ОбщийРеквизит", "CommonAttributes"),
    kind("ExchangePlan", "ПланОбмена", "ExchangePlans"),
    kind("FilterCriterion", "КритерийОтбора", "FilterCriteria"),
    kind(
        "EventSubscription",
        "ПодпискаНаСобытие",
        "EventSubscriptions",
    ),
    kind("ScheduledJob", "РегламентноеЗадание", "ScheduledJobs"),
    kind(
        "FunctionalOption",
        "ФункциональнаяОпция",
        "FunctionalOptions",
    ),
    kind(
        "FunctionalOptionsParameter",
        "ПараметрФункциональныхОпций",
        "FunctionalOptionsParameters",
    ),
    kind("DefinedType", "ОпределяемыйТип", "DefinedTypes"),
    kind("SettingsStorage", "ХранилищеНастроек", "SettingsStorages"),
    kind("CommonForm", "ОбщаяФорма", "CommonForms"),
    kind("CommonCommand", "ОбщаяКоманда", "CommonCommands"),
    kind("CommandGroup", "ГруппаКоманд", "CommandGroups"),
    kind("CommonTemplate", "ОбщийМакет", "CommonTemplates"),
    kind("CommonPicture", "ОбщаяКартинка", "CommonPictures"),
    kind("XDTOPackage", "ПакетXDTO", "XDTOPackages"),
    kind("WebService", "WebСервис", "WebServices"),
    kind("HTTPService", "HTTPСервис", "HTTPServices"),
    kind("WSReference", "WSСсылка", "WSReferences"),
    kind(
        "IntegrationService",
        "СервисИнтеграции",
        "IntegrationServices",
    ),
    kind("StyleItem", "ЭлементСтиля", "StyleItems"),
    kind("Style", "Стиль", "Styles"),
    LANGUAGE,
    kind("Constant", "Константа", "Constants"),
    kind("Catalog", "Справочник", "Catalogs"),
    kind("Document", "Документ", "Documents"),
    kind(
        "DocumentNumerator",
        "НумераторДокументов",
        "DocumentNumerators",
    ),
    kind("Sequence", "Последовательность", "Sequences"),
    kind("DocumentJournal", "ЖурналДокументов", "DocumentJournals"),
    kind("Enum", "Перечисление", "Enums"),
    kind("Report", "Отчет", "Reports"),
    kind("DataProcessor", "Обработка", "DataProcessors"),
    kind(
        "ChartOfCharacteristicTypes",
        "ПланВидовХарактеристик",
        "ChartsOfCharacteristicTypes",
    ),
    kind("ChartOfAccounts", "ПланСчетов", "ChartsOfAccounts"),
    kind(
        "ChartOfCalculationTypes",
        "ПланВидовРасчета",
        "ChartsOfCalculationTypes",
    ),
    kind(
        "InformationRegister",
        "РегистрСведений",
        "InformationRegisters",
    ),
    kind(
        "AccumulationRegister",
        "РегистрНакопления",
        "AccumulationRegisters",
    ),
    kind(
        "AccountingRegister",
        "РегистрБухгалтерии",
        "AccountingRegisters",
    ),
    kind(
        "CalculationRegister",
        "РегистрРасчета",
        "CalculationRegisters",
    ),
    kind("BusinessProcess", "БизнесПроцесс", "BusinessProcesses"),
    kind("Task", "Задача", "Tasks"),
    kind(
        "ExternalDataSource",
        "ВнешнийИсточникДанных",
        "ExternalDataSources",
    ),
    kind("Bot", "Бот", "Bots"),
    kind("WebSocketClient", "WebSocketКлиент", "WebSocketClients"),
    kind("PaletteColor", "ЦветПалитры", "PaletteColors"),
];

/// The languages of a configuration (EDT describes them inside `Configuration.mdo`).
pub const LANGUAGE: Kind = kind("Language", "Язык", "Languages");

/// The root object of an external data processor / report dump.
pub const EXTERNAL_DATA_PROCESSOR: Kind = kind("ExternalDataProcessor", "ВнешняяОбработка", "");
pub const EXTERNAL_REPORT: Kind = kind("ExternalReport", "ВнешнийОтчет", "");

/// The kind named `name`: English or Russian, singular, any letter case (`ё` = `е`); also the
/// English directory name (`Catalogs`).
pub fn find(name: &str) -> Option<Kind> {
    let wanted = fold(name.trim());
    KINDS
        .iter()
        .chain([&EXTERNAL_DATA_PROCESSOR, &EXTERNAL_REPORT])
        .find(|k| fold(k.english) == wanted || fold(k.russian) == wanted || fold(k.dir) == wanted)
        .copied()
}

/// The kind with this English name (as in the dump files).
pub fn by_english(name: &str) -> Option<Kind> {
    KINDS
        .iter()
        .chain([&EXTERNAL_DATA_PROCESSOR, &EXTERNAL_REPORT])
        .find(|k| k.english == name)
        .copied()
}

/// The kind whose collection element in EDT `Configuration.mdo` is `element`: the directory
/// name with a lowercase first letter (`catalogs`, `commonModules`, `xDTOPackages`).
pub fn by_edt_element(element: &str) -> Option<Kind> {
    KINDS
        .iter()
        .find(|k| is_edt_element(k.dir, element))
        .copied()
}

fn is_edt_element(dir: &str, element: &str) -> bool {
    let mut dir_chars = dir.chars();
    let mut element_chars = element.chars();
    match (dir_chars.next(), element_chars.next()) {
        (Some(d), Some(e)) => d.to_ascii_lowercase() == e && dir_chars.eq(element_chars),
        _ => false,
    }
}

/// Lowercase with `ё` as `е`, for comparisons of names typed by the model.
pub fn fold(text: &str) -> String {
    text.to_lowercase().replace('ё', "е")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The check of the vendor support has its own list of the directories.
    #[test]
    fn the_support_check_knows_every_directory() {
        let known = naparnik_core::onec::support::METADATA_DIRS;
        for kind in KINDS {
            assert!(known.contains(&kind.dir), "{}", kind.dir);
            let class = naparnik_core::onec::support::class_of(kind.dir);
            assert_eq!(class, kind.english);
        }
        // The interfaces of ordinary applications, which the tools do not show.
        assert!(known.contains(&"Interfaces"));
        assert_eq!(known.len(), KINDS.len() + 1);
    }

    #[test]
    fn kinds_by_any_name() {
        for name in ["Справочник", "справочник", "Catalog", "CATALOG", "Catalogs"]
        {
            assert_eq!(find(name).map(|k| k.english), Some("Catalog"), "{name}");
        }
        assert_eq!(find("Отчёт").map(|k| k.english), Some("Report"));
        assert_eq!(
            find("РегистрСведений").map(|k| k.dir),
            Some("InformationRegisters")
        );
        assert_eq!(
            find("внешняяобработка").map(|k| k.english),
            Some("ExternalDataProcessor")
        );
        assert_eq!(find("Нечто"), None);
        assert_eq!(
            by_english("CommonModule").map(|k| k.russian),
            Some("ОбщийМодуль")
        );
        for (element, english) in [
            ("catalogs", "Catalog"),
            ("commonModules", "CommonModule"),
            ("xDTOPackages", "XDTOPackage"),
            ("hTTPServices", "HTTPService"),
            ("chartsOfCharacteristicTypes", "ChartOfCharacteristicTypes"),
            ("languages", "Language"),
        ] {
            assert_eq!(by_edt_element(element).map(|k| k.english), Some(english));
        }
        for element in ["Catalogs", "defaultRoles", "defaultLanguage", "catalog", ""] {
            assert_eq!(by_edt_element(element), None, "{element}");
        }
        // Names are unique in every column.
        for (i, a) in KINDS.iter().enumerate() {
            for b in &KINDS[i + 1..] {
                assert!(a.english != b.english && a.russian != b.russian && a.dir != b.dir);
            }
        }
    }
}

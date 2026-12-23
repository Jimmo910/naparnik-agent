//! The Russian names of the kinds of form elements, as the platform calls them: 1C terms of the
//! `form_outline` result, the same for both dump formats.

/// Dump name (compared without regard to letter case: the formats differ in it) and 1C name.
const KINDS: [(&str, &str); 42] = [
    ("InputField", "ПолеВвода"),
    ("LabelField", "ПолеНадписи"),
    ("CheckBoxField", "ПолеФлажка"),
    ("RadioButtonField", "ПолеПереключателя"),
    ("PictureField", "ПолеКартинки"),
    ("CalendarField", "ПолеКалендаря"),
    ("PeriodField", "ПолеПериода"),
    ("TrackBarField", "ПолеПолосыРегулирования"),
    ("ProgressBarField", "ПолеИндикатора"),
    ("SpreadSheetDocumentField", "ПолеТабличногоДокумента"),
    ("TextDocumentField", "ПолеТекстовогоДокумента"),
    ("FormattedDocumentField", "ПолеФорматированногоДокумента"),
    ("HTMLDocumentField", "ПолеHTMLДокумента"),
    ("PDFDocumentField", "ПолеPDFДокумента"),
    ("GraphicalSchemaField", "ПолеГрафическойСхемы"),
    ("GeographicalSchemaField", "ПолеГеографическойСхемы"),
    ("ChartField", "ПолеДиаграммы"),
    ("GanttChartField", "ПолеДиаграммыГанта"),
    ("DendrogramField", "ПолеДендрограммы"),
    ("PlannerField", "ПолеПланировщика"),
    ("UsualGroup", "ОбычнаяГруппа"),
    ("ColumnGroup", "ГруппаКолонок"),
    ("Pages", "Страницы"),
    ("Page", "Страница"),
    ("CommandBar", "КоманднаяПанель"),
    ("AutoCommandBar", "КоманднаяПанель"),
    ("Popup", "Подменю"),
    ("ButtonGroup", "ГруппаКнопок"),
    ("ContextMenu", "КонтекстноеМеню"),
    ("ExtendedTooltip", "РасширеннаяПодсказка"),
    ("LabelDecoration", "ДекорацияНадпись"),
    ("Label", "ДекорацияНадпись"),
    ("PictureDecoration", "ДекорацияКартинка"),
    ("Picture", "ДекорацияКартинка"),
    ("Table", "Таблица"),
    ("Button", "Кнопка"),
    ("SearchStringAddition", "ОтображениеСтрокиПоиска"),
    ("ViewStatusAddition", "ОтображениеСостоянияПросмотра"),
    ("SearchControlAddition", "УправлениеПоиском"),
    // EDT classes left without a `type` and an `extInfo`: the default kinds.
    ("FormGroup", "ГруппаКнопок"),
    ("Decoration", "ДекорацияКартинка"),
    ("Addition", "ОтображениеСтрокиПоиска"),
];

/// The 1C name of a kind; an unknown kind stays as the dump names it.
pub(super) fn element_kind(kind: &str) -> &str {
    KINDS
        .iter()
        .find(|(dump, _)| dump.eq_ignore_ascii_case(kind))
        .map_or(kind, |&(_, name)| name)
}

#![allow(clippy::unwrap_used, clippy::expect_used)]
//! `form_outline` on small invented forms of both dump formats.

use std::fs;
use std::path::PathBuf;

use naparnik_core::protocol::Risk;
use naparnik_core::tool::{PathAccess, Tool, ToolContext, ToolOutcome, ToolOutput};
use naparnik_tools::onec::form::FormOutline;
use serde_json::{Value, json};

const CONFIGURATOR_DIR: &str = "Documents/Заказ/Forms/ФормаДокумента";
const EDT_DIR: &str = "src/Documents/Заказ/Forms/ФормаДокумента";

/// The same form as [`EDT`].
const CONFIGURATOR: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Form xmlns="http://v8.1c.ru/8.3/xcf/logform" xmlns:v8="http://v8.1c.ru/8.1/data/core">
	<Title>
		<v8:item><v8:lang>en</v8:lang><v8:content>Order</v8:content></v8:item>
		<v8:item><v8:lang>ru</v8:lang><v8:content>Заказ клиента</v8:content></v8:item>
	</Title>
	<AutoCommandBar name="ФормаКоманднаяПанель" id="-1">
		<Autofill>false</Autofill>
	</AutoCommandBar>
	<Events>
		<Event name="OnCreateAtServer">ПриСозданииНаСервере</Event>
		<Event name="OnOpen" callType="After">ПриОткрытииПосле</Event>
	</Events>
	<ChildItems>
		<UsualGroup name="ГруппаШапка" id="1">
			<Title><v8:item><v8:lang>ru</v8:lang><v8:content>Шапка</v8:content></v8:item></Title>
			<Width>20</Width>
			<ExtendedTooltip name="ГруппаШапкаРасширеннаяПодсказка" id="2"/>
			<ChildItems>
				<InputField name="Контрагент" id="3">
					<DataPath>Объект.Контрагент</DataPath>
					<BackColor>style:FieldBackColor</BackColor>
					<ContextMenu name="КонтрагентКонтекстноеМеню" id="4"/>
					<ExtendedTooltip name="КонтрагентРасширеннаяПодсказка" id="5"/>
					<Events>
						<Event name="OnChange">КонтрагентПриИзменении</Event>
						<Event name="StartChoice">КонтрагентНачалоВыбора</Event>
					</Events>
				</InputField>
			</ChildItems>
		</UsualGroup>
		<Pages name="Страницы" id="6">
			<ChildItems>
				<Page name="СтраницаТовары" id="7">
					<Title><v8:item><v8:lang>ru</v8:lang><v8:content>Товары</v8:content></v8:item></Title>
					<ChildItems>
						<Table name="Товары" id="8">
							<DataPath>Объект.Товары</DataPath>
							<ContextMenu name="ТоварыКонтекстноеМеню" id="9"/>
							<AutoCommandBar name="ТоварыКоманднаяПанель" id="10">
								<ChildItems>
									<Button name="ТоварыПодбор" id="11">
										<Type>CommandBarButton</Type>
										<CommandName>Form.Command.Подбор</CommandName>
										<ExtendedTooltip name="ТоварыПодборРасширеннаяПодсказка" id="12"/>
									</Button>
								</ChildItems>
							</AutoCommandBar>
							<ChildItems>
								<InputField name="ТоварыНоменклатура" id="13">
									<DataPath>Объект.Товары.Номенклатура</DataPath>
								</InputField>
							</ChildItems>
						</Table>
					</ChildItems>
				</Page>
			</ChildItems>
		</Pages>
		<LabelDecoration name="Подсказка" id="14">
			<Title formatted="false"><v8:item><v8:lang>ru</v8:lang><v8:content>Подсказка</v8:content></v8:item></Title>
			<ExtendedTooltip name="ПодсказкаРасширеннаяПодсказка" id="15">
				<Events>
					<Event name="URLProcessing">ПодсказкаОбработкаНавигационнойСсылки</Event>
				</Events>
			</ExtendedTooltip>
		</LabelDecoration>
	</ChildItems>
	<Attributes>
		<Attribute name="Объект" id="1">
			<Type><v8:Type>cfg:DocumentObject.ЗаказКлиента</v8:Type></Type>
			<MainAttribute>true</MainAttribute>
			<Columns>
				<AdditionalColumns table="Объект.Товары">
					<Column name="Остаток" id="1">
						<Type>
							<v8:Type>xs:decimal</v8:Type>
							<v8:NumberQualifiers><v8:Digits>15</v8:Digits><v8:FractionDigits>3</v8:FractionDigits></v8:NumberQualifiers>
						</Type>
					</Column>
				</AdditionalColumns>
			</Columns>
		</Attribute>
		<Attribute name="Отбор" id="2">
			<Type>
				<v8:Type>xs:string</v8:Type>
				<v8:Type>cfg:CatalogRef.Контрагенты</v8:Type>
				<v8:StringQualifiers><v8:Length>50</v8:Length></v8:StringQualifiers>
			</Type>
		</Attribute>
		<Attribute name="История" id="3">
			<Type><v8:Type>v8:ValueTable</v8:Type></Type>
			<Columns>
				<Column name="Дата" id="1">
					<Type>
						<v8:Type>xs:dateTime</v8:Type>
						<v8:DateQualifiers><v8:DateFractions>Date</v8:DateFractions></v8:DateQualifiers>
					</Type>
				</Column>
			</Columns>
		</Attribute>
	</Attributes>
	<Commands>
		<Command name="Подбор" id="1">
			<Title><v8:item><v8:lang>ru</v8:lang><v8:content>Подобрать</v8:content></v8:item></Title>
			<Action>ПодборВыполнить</Action>
		</Command>
	</Commands>
	<BaseForm version="2.10">
		<ChildItems><InputField name="Старое" id="1"/></ChildItems>
		<Attributes><Attribute name="Старый" id="1"/></Attributes>
	</BaseForm>
</Form>
"#;

const EDT: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<form:Form xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" xmlns:form="http://g5.1c.ru/v8/dt/form">
  <title><key>en</key><value>Order</value></title>
  <title><key>ru</key><value>Заказ клиента</value></title>
  <items xsi:type="form:FormGroup">
    <name>ГруппаШапка</name>
    <title><key>ru</key><value>Шапка</value></title>
    <extendedTooltip><name>ГруппаШапкаРасширеннаяПодсказка</name><type>Label</type></extendedTooltip>
    <items xsi:type="form:FormField">
      <name>Контрагент</name>
      <dataPath xsi:type="form:DataPath"><segments>Объект.Контрагент</segments></dataPath>
      <handlers><event>OnChange</event><name>КонтрагентПриИзменении</name></handlers>
      <contextMenu><name>КонтрагентКонтекстноеМеню</name><autoFill>true</autoFill></contextMenu>
      <type>InputField</type>
      <extInfo xsi:type="form:InputFieldExtInfo">
        <handlers><event>StartChoice</event><name>КонтрагентНачалоВыбора</name></handlers>
        <width>8</width>
      </extInfo>
    </items>
    <type>UsualGroup</type>
  </items>
  <items xsi:type="form:FormGroup">
    <name>Страницы</name>
    <items xsi:type="form:FormGroup">
      <name>СтраницаТовары</name>
      <title><key>ru</key><value>Товары</value></title>
      <items xsi:type="form:Table">
        <name>Товары</name>
        <dataPath xsi:type="form:DataPath"><segments>Объект.Товары</segments></dataPath>
        <contextMenu><name>ТоварыКонтекстноеМеню</name></contextMenu>
        <autoCommandBar>
          <name>ТоварыКоманднаяПанель</name>
          <items xsi:type="form:Button">
            <name>ТоварыПодбор</name>
            <type>CommandBarButton</type>
            <commandName>Form.Command.Подбор</commandName>
          </items>
        </autoCommandBar>
        <items xsi:type="form:FormField">
          <name>ТоварыНоменклатура</name>
          <dataPath xsi:type="form:DataPath"><segments>Объект.Товары.Номенклатура</segments></dataPath>
          <type>InputField</type>
        </items>
      </items>
      <type>Page</type>
    </items>
    <type>Pages</type>
  </items>
  <items xsi:type="form:Decoration">
    <name>Подсказка</name>
    <title><key>ru</key><value>Подсказка</value></title>
    <type>Label</type>
    <extendedTooltip>
      <name>ПодсказкаРасширеннаяПодсказка</name>
      <handlers><event>URLProcessing</event><name>ПодсказкаОбработкаНавигационнойСсылки</name></handlers>
      <type>Label</type>
    </extendedTooltip>
  </items>
  <autoCommandBar><name>ФормаКоманднаяПанель</name></autoCommandBar>
  <handlers><event>OnCreateAtServer</event><name>ПриСозданииНаСервере</name></handlers>
  <attributes>
    <name>Объект</name>
    <valueType><types>DocumentObject.ЗаказКлиента</types></valueType>
    <main>true</main>
    <additionalColumns>
      <tablePath xsi:type="form:DataPath"><segments>Объект.Товары</segments></tablePath>
      <columns>
        <name>Остаток</name>
        <valueType>
          <types>Number</types>
          <numberQualifiers><precision>15</precision><scale>3</scale></numberQualifiers>
        </valueType>
      </columns>
    </additionalColumns>
  </attributes>
  <attributes>
    <name>Отбор</name>
    <valueType>
      <types>String</types>
      <types>CatalogRef.Контрагенты</types>
      <stringQualifiers><length>50</length></stringQualifiers>
    </valueType>
  </attributes>
  <attributes>
    <name>История</name>
    <valueType><types>ValueTable</types></valueType>
    <columns>
      <name>Дата</name>
      <valueType><types>Date</types><dateQualifiers><dateFractions>Date</dateFractions></dateQualifiers></valueType>
    </columns>
  </attributes>
  <formCommands>
    <name>Подбор</name>
    <title><key>ru</key><value>Подобрать</value></title>
    <action xsi:type="form:FormCommandHandlerContainer">
      <handler><name>ПодборВыполнить</name></handler>
    </action>
  </formCommands>
  <commandInterface>
    <navigationPanel><items><command>Catalog.Контрагенты.StandardCommand.OpenList</command></items></navigationPanel>
  </commandInterface>
  <extInfo xsi:type="form:ObjectFormExtInfo">
    <handlers><event>OnOpen</event><name>ПриОткрытииПосле</name><callType>After</callType></handlers>
  </extInfo>
</form:Form>
"#;

const FORM_EVENTS: &str = "Form events (2):
  OnCreateAtServer -> ПриСозданииНаСервере
  OnOpen (After) -> ПриОткрытииПосле";

const ATTRIBUTES: &str = "Attributes (3):
  Объект: ДокументОбъект.ЗаказКлиента [main]
    Объект.Товары.Остаток: Число(15, 3)
  Отбор: Строка(50), СправочникСсылка.Контрагенты
  История: ТаблицаЗначений
    Дата: Дата (дата)";

const COMMANDS: &str = "Commands (1):
  Подбор -> ПодборВыполнить";

const ELEMENTS: &str = "Elements (10):
  ОбычнаяГруппа ГруппаШапка \"Шапка\"
    ПолеВвода Контрагент = Объект.Контрагент | OnChange -> КонтрагентПриИзменении; StartChoice -> КонтрагентНачалоВыбора
  Страницы Страницы
    Страница СтраницаТовары \"Товары\"
      Таблица Товары = Объект.Товары
        КоманднаяПанель ТоварыКоманднаяПанель
          Кнопка ТоварыПодбор command Form.Command.Подбор
        ПолеВвода ТоварыНоменклатура = Объект.Товары.Номенклатура
  ДекорацияНадпись Подсказка
    РасширеннаяПодсказка ПодсказкаРасширеннаяПодсказка | URLProcessing -> ПодсказкаОбработкаНавигационнойСсылки";

/// The whole form after the header line.
fn body() -> String {
    format!("Title: Заказ клиента\n{FORM_EVENTS}\n{ATTRIBUTES}\n{COMMANDS}\n{ELEMENTS}")
}

struct Project {
    _tmp: tempfile::TempDir,
    ctx: ToolContext,
}

impl Project {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = fs::canonicalize(tmp.path()).unwrap();
        let ctx = ToolContext::new(root.clone(), root);
        Self { _tmp: tmp, ctx }
    }

    /// Both forms with their modules.
    fn with_forms() -> Self {
        let project = Self::new();
        project.write(&format!("{CONFIGURATOR_DIR}/Ext/Form.xml"), CONFIGURATOR);
        project.write(&format!("{CONFIGURATOR_DIR}/Ext/Form/Module.bsl"), "");
        project.write(&format!("{EDT_DIR}/Form.form"), EDT);
        project.write(&format!("{EDT_DIR}/Module.bsl"), "");
        project
    }

    fn write(&self, path: &str, content: &str) {
        let file = self.ctx.project_root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }

    async fn run(&self, args: Value) -> ToolOutput {
        FormOutline.run(args, &self.ctx).await
    }

    async fn ok(&self, path: &str) -> String {
        let out = self.run(json!({"path": path})).await;
        assert_eq!(out.status, ToolOutcome::Ok, "{path}: {}", out.text);
        out.text
    }

    async fn error(&self, args: Value) -> String {
        let out = self.run(args.clone()).await;
        assert_eq!(out.status, ToolOutcome::Error, "{args}: {}", out.text);
        out.text
    }
}

/// The header line and the rest.
fn split(text: &str) -> (&str, &str) {
    text.split_once('\n').unwrap()
}

#[tokio::test]
async fn both_formats_read_the_same_form() {
    let project = Project::with_forms();
    for (file, content) in [
        (format!("{CONFIGURATOR_DIR}/Ext/Form.xml"), CONFIGURATOR),
        (format!("{EDT_DIR}/Form.form"), EDT),
    ] {
        let text = project.ok(&file).await;
        let (header, rest) = split(&text);
        assert_eq!(header, format!("{file}: {} lines", content.lines().count()));
        assert_eq!(rest, body(), "{file}");
    }
}

#[tokio::test]
async fn the_directory_and_the_module_of_a_form_lead_to_its_file() {
    let project = Project::with_forms();
    for (file, given) in [
        (
            format!("{CONFIGURATOR_DIR}/Ext/Form.xml"),
            vec![
                CONFIGURATOR_DIR.to_owned(),
                format!("{CONFIGURATOR_DIR}/Ext"),
                format!("{CONFIGURATOR_DIR}/Ext/Form"),
                format!("{CONFIGURATOR_DIR}/Ext/Form/Module.bsl"),
            ],
        ),
        (
            format!("{EDT_DIR}/Form.form"),
            vec![EDT_DIR.to_owned(), format!("{EDT_DIR}/Module.bsl")],
        ),
    ] {
        for path in given {
            let text = project.ok(&path).await;
            assert!(text.starts_with(&format!("{file}: ")), "{path}: {text}");
            assert_eq!(split(&text).1, body(), "{path}");
        }
    }
}

#[tokio::test]
async fn only_gives_one_part() {
    let project = Project::with_forms();
    let element_events = "Element events (3):
  Контрагент.OnChange -> КонтрагентПриИзменении
  Контрагент.StartChoice -> КонтрагентНачалоВыбора
  ПодсказкаРасширеннаяПодсказка.URLProcessing -> ПодсказкаОбработкаНавигационнойСсылки";
    let events = format!("{FORM_EVENTS}\n{element_events}");
    for dir in [CONFIGURATOR_DIR, EDT_DIR] {
        for (only, expected) in [
            ("attributes", ATTRIBUTES),
            ("commands", COMMANDS),
            ("elements", ELEMENTS),
            ("events", events.as_str()),
        ] {
            let out = project.run(json!({"path": dir, "only": only})).await;
            assert_eq!(split(&out.text).1, expected, "{dir} {only}");
        }
    }
    let bad = project
        .error(json!({"path": CONFIGURATOR_DIR, "only": "layout"}))
        .await;
    assert!(bad.starts_with("only must be"), "{bad}");
}

#[tokio::test]
async fn bom_and_crlf_change_nothing() {
    let project = Project::new();
    for (file, content) in [("Ext/Form.xml", CONFIGURATOR), ("Form.form", EDT)] {
        let windows = format!("\u{feff}{}", content.replace('\n', "\r\n"));
        project.write(file, &windows);
        assert_eq!(split(&project.ok(file).await).1, body(), "{file}");
    }
}

#[tokio::test]
async fn a_large_form_is_cut_with_the_line_to_read_on_from() {
    let project = Project::new();
    let mut form =
        String::from("<Form>\n<ChildItems>\n<UsualGroup name=\"Группа\">\n<ChildItems>\n");
    for i in 0..3000 {
        form.push_str(&format!(
            "<InputField name=\"Поле{i}\">\n<DataPath>Объект.Поле{i}</DataPath>\n</InputField>\n"
        ));
    }
    form.push_str("</ChildItems>\n</UsualGroup>\n</ChildItems>\n</Form>\n");
    project.write("Ext/Form.xml", &form);
    let text = project.ok("Ext/Form.xml").await;
    assert!(
        text.chars().count() <= project.ctx.limits.max_output_chars,
        "{}",
        text.chars().count()
    );
    assert!(
        text.starts_with("Ext/Form.xml: 9008 lines\nElements (3001):\n"),
        "{:?}",
        text.lines().take(3).collect::<Vec<_>>()
    );
    let note = text.lines().last().unwrap();
    assert!(note.contains("of 3001 entries shown"), "{note}");
    let shown: usize = note
        .trim_start_matches("… ")
        .split(' ')
        .next()
        .unwrap()
        .parse()
        .unwrap();
    // The group and `shown - 1` fields are shown: the note names the line of the next field.
    let next = shown - 1;
    let line = 5 + 3 * next;
    assert!(note.contains(&format!("offset={line}")), "{note}");
    assert_eq!(
        form.lines().nth(line - 1).unwrap(),
        format!("<InputField name=\"Поле{next}\">")
    );
    assert!(!text.contains(&format!("Поле{next} ")), "{note}");
}

#[tokio::test]
async fn a_broken_form_is_shown_as_far_as_it_was_read() {
    let project = Project::new();
    let cut = CONFIGURATOR.split_once("\t<Commands>").unwrap().0;
    project.write("cut/Form.xml", cut);
    let text = project.ok("cut/Form.xml").await;
    assert!(text.contains("\nNote: the file is cut off"), "{text}");
    assert!(text.contains(ATTRIBUTES), "{text}");
    assert!(text.contains(ELEMENTS), "{text}");

    project.write(
        "wrong/Form.xml",
        "<Form><ChildItems><InputField name=\"А\"></Wrong></ChildItems></Form>",
    );
    let text = project.ok("wrong/Form.xml").await;
    assert!(text.contains("\nNote: XML parse error"), "{text}");
    assert!(text.ends_with("\n  ПолеВвода А"), "{text}");

    let deep = format!("<Form>{}", "<a>".repeat(300));
    project.write("deep/Form.xml", &deep);
    let text = project.ok("deep/Form.xml").await;
    assert!(text.contains("nested deeper than 200 levels"), "{text}");

    let many = format!(
        "<Form><Attributes>{}</Attributes></Form>",
        "<Attribute name=\"а\"/>".repeat(20_001)
    );
    project.write("many/Form.xml", &many);
    let text = project.ok("many/Form.xml").await;
    assert!(text.contains("more than 20000 entries"), "{text}");

    project.write("empty/Form.xml", "<Form/>");
    let text = project.ok("empty/Form.xml").await;
    assert_eq!(text, "empty/Form.xml: 1 lines\n(nothing to show)");
}

#[tokio::test]
async fn what_is_not_a_form_is_refused_with_what_was_expected() {
    let project = Project::with_forms();
    project.write("text/Form.xml", "not xml at all");
    project.write("other/Form.xml", "<MetaDataObject/>");
    project.write("Form.txt", "x");
    project.write("CommonModules/Общий/Ext/Module.bsl", "");
    for path in [
        "text/Form.xml",
        "other/Form.xml",
        "Form.txt",
        "CommonModules/Общий/Ext/Module.bsl",
        "Documents/Заказ",
    ] {
        let text = project.error(json!({"path": path})).await;
        assert!(text.contains("not a managed form"), "{path}: {text}");
        assert!(text.contains("Ext/Form.xml"), "{path}: {text}");
    }
    project.write("torn/Form.xml", "<Form");
    let text = project.error(json!({"path": "torn/Form.xml"})).await;
    assert!(text.contains("XML parse error"), "{text}");

    let missing = project.run(json!({"path": "нет/Form.xml"})).await;
    assert!(missing.missing, "{}", missing.text);
    assert!(missing.text.contains("file not found"), "{}", missing.text);

    project.write(".env", "x");
    let secret = project.error(json!({"path": ".env"})).await;
    assert!(secret.contains("a file with secrets"), "{secret}");
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_that_leads_outside_the_project_is_not_followed() {
    let outside = Project::new();
    outside.write("Form.xml", CONFIGURATOR);
    let project = Project::new();
    let ext = project.ctx.project_root.join("Forms/Ф/Ext");
    fs::create_dir_all(&ext).unwrap();
    std::os::unix::fs::symlink(
        outside.ctx.project_root.join("Form.xml"),
        ext.join("Form.xml"),
    )
    .unwrap();
    for path in ["Forms/Ф", "Forms/Ф/Ext/Form.xml"] {
        let text = project.error(json!({"path": path})).await;
        assert!(text.contains("leads outside the project"), "{path}: {text}");
        assert!(!text.contains("Контрагент"), "{path}: {text}");
    }
    // The same file named where it is: the engine asks about it, the tool reads it.
    let real = outside.ctx.project_root.join("Form.xml");
    let out = project.run(json!({"path": real})).await;
    assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
}

/// The engine asks about a path outside the project; once it is allowed the tool reads it.
#[tokio::test]
async fn a_form_named_outside_the_project_is_read() {
    let outside = Project::with_forms();
    outside.write(".env", "x");
    let project = Project::new();
    let dir = outside.ctx.project_root.join(CONFIGURATOR_DIR);
    for path in [dir.join("Ext").join("Form.xml"), dir] {
        let out = project.run(json!({"path": path})).await;
        assert_eq!(out.status, ToolOutcome::Ok, "{}", out.text);
        assert!(out.text.contains("ПолеВвода Контрагент"), "{}", out.text);
    }
    let secret = outside.ctx.project_root.join(".env");
    let text = project.error(json!({"path": secret})).await;
    assert!(text.contains("a file with secrets"), "{text}");
}

#[tokio::test]
async fn edt_groups_and_additions_without_a_type_get_their_default_kind() {
    let project = Project::new();
    let group = |name: &str, ext: &str| {
        format!(
            "<items xsi:type=\"form:FormGroup\"><name>{name}</name>\
             <extInfo xsi:type=\"form:{ext}\"/></items>"
        )
    };
    let form = format!(
        "<form:Form>{}{}\
         <items xsi:type=\"form:FormGroup\"><name>Г</name></items>\
         <items xsi:type=\"form:Addition\"><name>П</name>\
         <extInfo xsi:type=\"form:SearchStringAdditionExtInfo\"/></items>\
         <items xsi:type=\"form:Addition\"><name>У</name>\
         <type>SearchControlAddition</type>\
         <extInfo xsi:type=\"form:SearchControlAdditionExtInfo\"/></items>\
         <items xsi:type=\"form:Addition\"><name>Д</name></items></form:Form>",
        group("Кнопки", "ButtonGroupExtInfo"),
        group("Вкладка", "PageGroupExtInfo"),
    );
    project.write("Form.form", &form);
    let expected = "Elements (6):
  ГруппаКнопок Кнопки
  Страница Вкладка
  ГруппаКнопок Г
  ОтображениеСтрокиПоиска П
  УправлениеПоиском У
  ОтображениеСтрокиПоиска Д";
    assert_eq!(split(&project.ok("Form.form").await).1, expected);
}

/// EDT leaves `type` out of a picture decoration, a label carries `Label`.
#[tokio::test]
async fn edt_decorations_are_told_apart_without_a_type() {
    let project = Project::new();
    let decoration = |name: &str, inside: &str| {
        format!("<items xsi:type=\"form:Decoration\"><name>{name}</name>{inside}</items>")
    };
    let form = format!(
        "<form:Form>{}{}{}{}</form:Form>",
        decoration(
            "Картинка",
            "<extInfo xsi:type=\"form:PictureDecorationExtInfo\"/>"
        ),
        decoration(
            "Надпись",
            "<type>Label</type><extInfo xsi:type=\"form:LabelDecorationExtInfo\"/>"
        ),
        decoration(
            "ПоКлассу",
            "<extInfo xsi:type=\"form:LabelDecorationExtInfo\"/>"
        ),
        decoration("Пустая", ""),
    );
    project.write("Form.form", &form);
    let expected = "Elements (4):
  ДекорацияКартинка Картинка
  ДекорацияНадпись Надпись
  ДекорацияНадпись ПоКлассу
  ДекорацияКартинка Пустая";
    assert_eq!(split(&project.ok("Form.form").await).1, expected);
}

#[tokio::test]
async fn a_dynamic_list_names_its_main_table_and_marks_a_query_of_its_own() {
    let project = Project::new();
    let configurator = |name: &str, settings: &str| {
        format!(
            "<Attribute name=\"{name}\"><Type><v8:Type>cfg:DynamicList</v8:Type></Type>\
             <Settings xsi:type=\"DynamicList\">{settings}</Settings></Attribute>"
        )
    };
    let edt = |name: &str, ext: &str| {
        format!(
            "<attributes><name>{name}</name><valueType><types>DynamicList</types></valueType>\
             <extInfo xsi:type=\"form:DynamicListExtInfo\">{ext}</extInfo></attributes>"
        )
    };
    let attributes = [
        configurator(
            "Список",
            "<ManualQuery>false</ManualQuery><MainTable>Catalog.Товары</MainTable>",
        ),
        configurator(
            "Подбор",
            "<ManualQuery>true</ManualQuery><QueryText>ВЫБРАТЬ 1</QueryText>\
             <MainTable>Catalog.Товары</MainTable>",
        ),
        configurator(
            "Свой",
            "<ManualQuery>true</ManualQuery><QueryText>ВЫБРАТЬ 2</QueryText>",
        ),
    ];
    project.write(
        "Form.xml",
        &format!(
            "<Form><Attributes>{}</Attributes></Form>",
            attributes.concat()
        ),
    );
    let attributes = [
        edt("Список", "<mainTable>Catalog.Товары</mainTable>"),
        edt(
            "Подбор",
            "<queryText>ВЫБРАТЬ 1</queryText><mainTable>Catalog.Товары</mainTable>\
             <customQuery>true</customQuery>",
        ),
        edt(
            "Свой",
            "<queryText>ВЫБРАТЬ 2</queryText><customQuery>true</customQuery>",
        ),
    ];
    project.write(
        "Form.form",
        &format!("<form:Form>{}</form:Form>", attributes.concat()),
    );
    let expected = "Attributes (3):
  Список: ДинамическийСписок (Catalog.Товары)
  Подбор: ДинамическийСписок (Catalog.Товары, custom query)
  Свой: ДинамическийСписок (custom query)";
    for file in ["Form.xml", "Form.form"] {
        assert_eq!(split(&project.ok(file).await).1, expected, "{file}");
    }
}

#[tokio::test]
async fn parameters_are_shown_with_types_and_the_key_mark() {
    let project = Project::new();
    project.write(
        "Form.xml",
        "<Form><Parameters>\
         <Parameter name=\"Документ\"><Type><v8:Type>cfg:DocumentRef.Заказ</v8:Type></Type>\
         <KeyParameter>true</KeyParameter></Parameter>\
         <Parameter name=\"Данные\"><Type/></Parameter></Parameters></Form>",
    );
    project.write(
        "Form.form",
        "<form:Form>\
         <parameters><name>Документ</name>\
         <valueType><types>DocumentRef.Заказ</types></valueType>\
         <keyParameter>true</keyParameter></parameters>\
         <parameters><name>Данные</name><valueType/></parameters></form:Form>",
    );
    let expected = "Parameters (2):
  Документ: ДокументСсылка.Заказ [key]
  Данные";
    for file in ["Form.xml", "Form.form"] {
        assert_eq!(split(&project.ok(file).await).1, expected, "{file}");
        let only = project
            .run(json!({"path": file, "only": "parameters"}))
            .await;
        assert_eq!(split(&only.text).1, expected, "{file}");
    }
}

#[tokio::test]
async fn several_data_paths_of_an_element_are_separated_by_commas() {
    let project = Project::new();
    let path = |segments: &str| {
        format!("<paths xsi:type=\"form:DataPath\"><segments>{segments}</segments></paths>")
    };
    project.write(
        "Form.form",
        &format!(
            "<form:Form><items xsi:type=\"form:FormField\"><name>Поле</name>\
             <dataPath xsi:type=\"form:MultiLanguageDataPath\">{}{}</dataPath>\
             <type>InputField</type></items></form:Form>",
            path("Объект.Наименование"),
            path("Объект.Description")
        ),
    );
    assert_eq!(
        split(&project.ok("Form.form").await).1,
        "Elements (1):\n  ПолеВвода Поле = Объект.Наименование, Объект.Description"
    );
}

#[tokio::test]
async fn the_table_of_a_gantt_chart_is_shown_with_what_is_in_it() {
    let project = Project::new();
    project.write(
        "Form.xml",
        "<Form><ChildItems><GanttChartField name=\"Диаграмма\">\
         <Table name=\"Таблица\"><ChildItems><InputField name=\"Текст\">\
         <Events><Event name=\"OnChange\">ТекстПриИзменении</Event></Events>\
         </InputField></ChildItems>\
         <Events><Event name=\"Selection\">ТаблицаВыбор</Event></Events>\
         </Table></GanttChartField></ChildItems></Form>",
    );
    project.write(
        "Form.form",
        "<form:Form><items xsi:type=\"form:FormField\"><name>Диаграмма</name>\
         <type>GanttChartField</type>\
         <extInfo xsi:type=\"form:GanttChartFieldExtInfo\"><autoTable><name>Таблица</name>\
         <items xsi:type=\"form:FormField\"><name>Текст</name>\
         <handlers><event>OnChange</event><name>ТекстПриИзменении</name></handlers>\
         <type>InputField</type></items>\
         <handlers><event>Selection</event><name>ТаблицаВыбор</name></handlers>\
         </autoTable></extInfo></items></form:Form>",
    );
    let expected = "Elements (3):
  ПолеДиаграммыГанта Диаграмма
    Таблица Таблица | Selection -> ТаблицаВыбор
      ПолеВвода Текст | OnChange -> ТекстПриИзменении";
    for file in ["Form.xml", "Form.form"] {
        assert_eq!(split(&project.ok(file).await).1, expected, "{file}");
    }
}

#[tokio::test]
async fn a_row_names_a_limited_number_of_handlers() {
    let project = Project::new();
    let long = "П".repeat(150);
    let events: String = (0..500)
        .map(|i| format!("<Event name=\"E{i}\">{long}</Event>"))
        .collect();
    let actions: String = (0..32).map(|i| format!("<Action>Д{i}</Action>")).collect();
    project.write(
        "Form.xml",
        &format!(
            "<Form><ChildItems><InputField name=\"Поле\"><Events>{events}</Events></InputField>\
             </ChildItems><Commands><Command name=\"К\">{actions}</Command></Commands></Form>"
        ),
    );
    let text = project.ok("Form.xml").await;
    assert!(
        text.chars().count() <= project.ctx.limits.max_output_chars,
        "{}",
        text.chars().count()
    );
    assert!(text.contains("-> Д29, and 2 more\n"), "{text}");
    assert!(!text.contains("Д30"), "{text}");
    assert!(text.ends_with("; and 470 more"), "{text}");
    assert!(!text.contains("E30 "), "{text}");
}

/// In the file the elements come before the attributes: a line to read on from would skip them.
#[tokio::test]
async fn a_form_cut_before_its_elements_names_the_parts_to_ask_for() {
    let project = Project::new();
    let attributes: String = (0..3000)
        .map(|i| format!("<Attribute name=\"Реквизит{i}\"/>\n"))
        .collect();
    project.write(
        "Form.xml",
        &format!(
            "<Form>\n<ChildItems><InputField name=\"Поле\"/></ChildItems>\n\
             <Attributes>\n{attributes}</Attributes>\n\
             <Commands><Command name=\"К\"/></Commands>\n</Form>\n"
        ),
    );
    let text = project.ok("Form.xml").await;
    let note = text.lines().last().unwrap();
    assert!(
        note.ends_with(r#"ask for each: only="attributes", only="commands", only="elements""#),
        "{note}"
    );
    assert!(!note.contains("offset="), "{note}");
    // One part is cut with the line to read on from, as before.
    let one = project
        .run(json!({"path": "Form.xml", "only": "attributes"}))
        .await;
    let note = one.text.lines().last().unwrap();
    assert!(note.contains("offset="), "{note}");
}

#[test]
fn reads_only_and_names_the_file_it_reads() {
    let project = Project::with_forms();
    let ctx = &project.ctx;
    let file = format!("{CONFIGURATOR_DIR}/Ext/Form.xml");
    let args = json!({"path": file});
    assert_eq!(FormOutline.risk(&args, ctx), Risk::ReadOnly);
    assert_eq!(FormOutline.summary(&args, ctx), file);
    assert_eq!(
        FormOutline.paths(&args, ctx),
        [PathAccess::Read(PathBuf::from(&file))]
    );
    // For a directory or a module the permission rules see the form file too.
    let read = ctx.project_root.join(EDT_DIR).join("Form.form");
    for given in [EDT_DIR.to_owned(), format!("{EDT_DIR}/Module.bsl")] {
        assert_eq!(
            FormOutline.paths(&json!({"path": given}), ctx),
            [
                PathAccess::Read(PathBuf::from(&given)),
                PathAccess::Read(read.clone())
            ]
        );
    }
}

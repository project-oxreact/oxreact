// SPDX-License-Identifier: MIT

use oxreact_mirror::Document;
use oxreact_types::{NodeId, a11y::accesskit::Role};

fn explicit_role(doc: &Document, id: NodeId) -> Option<Role> {
    let attr = |name| doc.attribute_str(id, name);
    for token in attr("role").unwrap_or_default().split_ascii_whitespace() {
        let role = match token.to_ascii_lowercase().as_str() {
            "none" | "presentation"
                if focusable(doc, id)
                    || [
                        "aria-atomic",
                        "aria-busy",
                        "aria-controls",
                        "aria-current",
                        "aria-describedby",
                        "aria-description",
                        "aria-details",
                        "aria-disabled",
                        "aria-errormessage",
                        "aria-flowto",
                        "aria-haspopup",
                        "aria-hidden",
                        "aria-invalid",
                        "aria-keyshortcuts",
                        "aria-label",
                        "aria-labelledby",
                        "aria-live",
                        "aria-owns",
                        "aria-relevant",
                        "aria-roledescription",
                    ]
                    .iter()
                    .any(|a| attr(a).is_some()) =>
            {
                break;
            }
            "none" | "presentation" => Role::Unknown,
            "button" => Role::Button,
            "checkbox" => Role::CheckBox,
            "radio" => Role::RadioButton,
            "switch" => Role::Switch,
            "link" => Role::Link,
            "heading" => Role::Heading,
            "img" => Role::Image,
            "list" => Role::List,
            "listitem" => Role::ListItem,
            "region" => Role::Region,
            "main" => Role::Main,
            "navigation" => Role::Navigation,
            "banner" => Role::Banner,
            "contentinfo" => Role::ContentInfo,
            "form" => Role::Form,
            "search" => Role::Search,
            "complementary" => Role::Complementary,
            "dialog" => Role::Dialog,
            "alertdialog" => Role::AlertDialog,
            "alert" => Role::Alert,
            "status" => Role::Status,
            "log" => Role::Log,
            "group" => Role::Group,
            "combobox" => Role::ComboBox,
            "listbox" => Role::ListBox,
            "option" => Role::ListBoxOption,
            "textbox" if attr("aria-multiline") == Some("true") => Role::MultilineTextInput,
            "textbox" => Role::TextInput,
            "searchbox" => Role::SearchInput,
            "slider" => Role::Slider,
            "spinbutton" => Role::SpinButton,
            "progressbar" => Role::ProgressIndicator,
            "meter" => Role::Meter,
            "menu" => Role::Menu,
            "menubar" => Role::MenuBar,
            "menuitem" => Role::MenuItem,
            "menuitemcheckbox" => Role::MenuItemCheckBox,
            "menuitemradio" => Role::MenuItemRadio,
            "toolbar" => Role::Toolbar,
            "tab" => Role::Tab,
            "tablist" => Role::TabList,
            "tabpanel" => Role::TabPanel,
            "table" => Role::Table,
            "grid" => Role::Grid,
            "rowgroup" => Role::RowGroup,
            "row" => Role::Row,
            "cell" => Role::Cell,
            "gridcell" => Role::GridCell,
            "columnheader" => Role::ColumnHeader,
            "rowheader" => Role::RowHeader,
            "tree" => Role::Tree,
            "treegrid" => Role::TreeGrid,
            "treeitem" => Role::TreeItem,
            _ => continue,
        };
        return Some(role);
    }
    None
}

pub(crate) fn role(doc: &Document, id: NodeId) -> Role {
    if let Some(role) = explicit_role(doc, id) {
        return role;
    }
    let attr = |name| doc.attribute_str(id, name);
    let named = || {
        attr("aria-label").is_some() || attr("aria-labelledby").is_some() || attr("title").is_some()
    };
    match doc.html_element(id).unwrap_or_default() {
        "summary" => Role::DisclosureTriangle,
        "button" => Role::Button,
        "a" | "area" if attr("href").is_some() => Role::Link,
        "input" => match attr("type").unwrap_or("text").to_ascii_lowercase().as_str() {
            "checkbox" => Role::CheckBox,
            "radio" => Role::RadioButton,
            "button" | "submit" | "reset" | "image" | "file" => Role::Button,
            "password" => Role::PasswordInput,
            "range" => Role::Slider,
            "number" => Role::SpinButton,
            "search" => Role::SearchInput,
            "email" => Role::EmailInput,
            "url" => Role::UrlInput,
            "tel" => Role::PhoneNumberInput,
            _ => Role::TextInput,
        },
        "progress" => Role::ProgressIndicator,
        "meter" => Role::Meter,
        "textarea" => Role::MultilineTextInput,
        "select"
            if attr("multiple").is_some()
                || attr("size")
                    .and_then(|n| n.parse::<u32>().ok())
                    .is_some_and(|n| n > 1) =>
        {
            Role::ListBox
        }
        "select" => Role::ComboBox,
        "option" => Role::ListBoxOption,
        "img" if attr("alt") == Some("") && !named() && !focusable(doc, id) => Role::Unknown,
        "img" => Role::Image,
        "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => Role::Heading,
        "ul" | "ol" | "menu" => Role::List,
        "li" if doc.flat_parent(id).is_some_and(|parent| {
            matches!(doc.html_element(parent), Some("ul" | "ol" | "menu"))
                && role(doc, parent) != Role::List
        }) =>
        {
            Role::Unknown
        }
        "li" => Role::ListItem,
        "p" => Role::Paragraph,
        "main" => Role::Main,
        "nav" => Role::Navigation,
        "article" => Role::Article,
        "aside" => Role::Complementary,
        "section" if named() => Role::Region,
        "form" if named() => Role::Form,
        "header" | "footer" => {
            let scoped =
                std::iter::successors(doc.flat_parent(id), |&n| doc.flat_parent(n)).any(|n| {
                    matches!(
                        doc.html_element(n),
                        Some("article" | "aside" | "main" | "nav" | "section")
                    )
                });
            match (doc.html_element(id), scoped) {
                (Some("header"), false) => Role::Banner,
                (Some("footer"), false) => Role::ContentInfo,
                (Some("header"), true) => Role::SectionHeader,
                _ => Role::SectionFooter,
            }
        }

        "dialog" => Role::Dialog,
        "fieldset" => Role::Group,
        "iframe" => Role::Iframe,
        "canvas" => Role::Canvas,
        "table" => Role::Table,
        tag @ ("thead" | "tbody" | "tfoot" | "tr" | "td" | "th") => {
            let mut table = None;
            let mut row = false;
            for parent in std::iter::successors(doc.flat_parent(id), |&n| doc.flat_parent(n)) {
                let native = match doc.html_element(parent) {
                    Some("table") => Some(Role::Table),
                    Some("tr") => Some(Role::Row),
                    Some("thead" | "tbody" | "tfoot") => Some(Role::RowGroup),
                    _ => None,
                };
                match explicit_role(doc, parent).or(native) {
                    Some(role @ (Role::Table | Role::Grid | Role::TreeGrid)) => {
                        table = Some(role);
                        break;
                    }
                    Some(Role::Row) => row = true,
                    Some(Role::RowGroup) | None => {}
                    _ => return Role::GenericContainer,
                }
            }
            let Some(table) = table else {
                return Role::GenericContainer;
            };
            match tag {
                "tr" => Role::Row,
                "td" | "th" if !row => Role::GenericContainer,
                "td" if matches!(table, Role::Grid | Role::TreeGrid) => Role::GridCell,
                "td" => Role::Cell,
                "th" if attr("scope") == Some("row") => Role::RowHeader,
                "th" => Role::ColumnHeader,
                _ => Role::RowGroup,
            }
        }
        "caption" => Role::Caption,
        _ if doc.is_svg_root(id) => Role::SvgRoot,
        _ if doc.html_element(id).is_some() && attr("popover").is_some() => Role::Group,
        _ => Role::GenericContainer,
    }
}

pub(crate) fn focusable(doc: &Document, id: NodeId) -> bool {
    let attr = |name| doc.attribute_str(id, name);
    attr("tabindex").is_some_and(|v| v.trim().parse::<i32>().is_ok())
        || matches!(
            doc.html_element(id),
            Some("button" | "input" | "textarea" | "select" | "iframe" | "summary")
        )
        || matches!(doc.html_element(id), Some("a" | "area")) && attr("href").is_some()
        || attr("contenteditable").is_some_and(|v| v == "true" || v.is_empty())
}

pub(crate) fn name_from_content(role: Role) -> bool {
    matches!(
        role,
        Role::Button
            | Role::DisclosureTriangle
            | Role::Heading
            | Role::Link
            | Role::CheckBox
            | Role::RadioButton
            | Role::Switch
            | Role::ListBoxOption
            | Role::MenuItem
            | Role::MenuItemCheckBox
            | Role::MenuItemRadio
            | Role::Tab
            | Role::TreeItem
            | Role::ColumnHeader
            | Role::RowHeader
            | Role::Cell
            | Role::GridCell
    )
}

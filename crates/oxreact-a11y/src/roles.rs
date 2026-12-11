// SPDX-License-Identifier: MIT

use oxreact_mirror::Document;
use oxreact_types::{NodeId, a11y::accesskit::Role};

pub(crate) fn role(doc: &Document, id: NodeId) -> Role {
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
            "treeitem" => Role::TreeItem,
            _ => continue,
        };
        return role;
    }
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
        "ul" | "ol" => Role::List,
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
        "thead" | "tbody" | "tfoot" => Role::RowGroup,
        "tr" => Role::Row,
        "td" => Role::Cell,
        "th" if attr("scope") == Some("row") => Role::RowHeader,
        "th" => Role::ColumnHeader,
        "caption" => Role::Caption,
        _ if doc.is_svg_root(id) => Role::SvgRoot,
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

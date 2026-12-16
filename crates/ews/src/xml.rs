use quick_xml::Reader;
use quick_xml::events::{BytesStart, BytesText, Event};

/// A namespace-agnostic XML tree. EWS answers use the `m:`/`t:` prefixes for the same
/// exchange schema namespaces, so only local names are kept.
#[derive(Debug, Clone, Default)]
pub(crate) struct Node {
    pub(crate) name: String,
    attrs: Vec<(String, String)>,
    pub(crate) text: String,
    pub(crate) children: Vec<Node>,
}

impl Node {
    pub(crate) fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|child| child.name == name)
    }

    pub(crate) fn child_ending(&self, suffix: &str) -> Option<&Node> {
        self.children
            .iter()
            .find(|child| child.name.ends_with(suffix))
    }

    pub(crate) fn children_named<'a>(
        &'a self,
        name: &'a str,
    ) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |child| child.name == name)
    }

    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    pub(crate) fn text_value(&self) -> &str {
        self.text.trim()
    }

    pub(crate) fn text_of(&self, name: &str) -> Option<&str> {
        self.child(name).map(Node::text_value)
    }

    /// Depth-first search for the first element with this local name.
    pub(crate) fn find(&self, name: &str) -> Option<&Node> {
        if self.name == name {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(name))
    }
}

pub(crate) fn parse(xml: &str) -> Result<Node, String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);
    reader.config_mut().expand_empty_elements = true;
    let mut stack = vec![Node {
        name: "#root".to_owned(),
        ..Node::default()
    }];
    loop {
        match reader.read_event() {
            Ok(Event::Start(start)) => stack.push(start_node(&start)?),
            Ok(Event::Empty(start)) => {
                let node = start_node(&start)?;
                stack
                    .last_mut()
                    .expect("root element stays")
                    .children
                    .push(node);
            }
            Ok(Event::Text(text)) => {
                let decoded = decode_text(&text)?;
                stack
                    .last_mut()
                    .expect("root element stays")
                    .text
                    .push_str(&decoded);
            }
            Ok(Event::CData(text)) => {
                let decoded = text.decode().map_err(|error| error.to_string())?;
                stack
                    .last_mut()
                    .expect("root element stays")
                    .text
                    .push_str(&decoded);
            }
            Ok(Event::End(_)) => {
                let node = stack.pop().expect("balanced element");
                stack
                    .last_mut()
                    .expect("root element stays")
                    .children
                    .push(node);
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(error) => return Err(error.to_string()),
        }
    }
    let root = stack.pop().expect("root element stays");
    root.children
        .into_iter()
        .next()
        .ok_or_else(|| "empty XML answer".to_owned())
}

fn start_node(start: &BytesStart<'_>) -> Result<Node, String> {
    let name = String::from_utf8_lossy(start.local_name().as_ref()).into_owned();
    let mut attrs = Vec::new();
    for attribute in start.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let key = String::from_utf8_lossy(attribute.key.local_name().as_ref()).into_owned();
        let value = attribute
            .unescape_value()
            .map_err(|error| error.to_string())?
            .into_owned();
        attrs.push((key, value));
    }
    Ok(Node {
        name,
        attrs,
        text: String::new(),
        children: Vec::new(),
    })
}

fn decode_text(text: &BytesText<'_>) -> Result<String, String> {
    Ok(text
        .unescape()
        .map_err(|error| error.to_string())?
        .into_owned())
}

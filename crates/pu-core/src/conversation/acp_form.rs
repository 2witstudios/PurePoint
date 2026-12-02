//! Project the ACP v1 form subset the shared question cards can represent.
use std::collections::{HashMap, HashSet};

use serde_json::{Map, Value, json};

use super::driver::str_at;
use super::{Decision, DriverError, Question, QuestionOption};

pub(super) struct Form {
    fields: Vec<Field>,
}

struct Field {
    question: Question,
    values: HashMap<String, Value>,
    required: bool,
    skip: Option<String>,
}

impl Form {
    pub(super) fn parse(params: &Value) -> Option<Self> {
        if params["mode"] != "form" {
            return None;
        }
        let schema = &params["requestedSchema"];
        let properties = schema["properties"].as_object()?;
        if properties.len() > 16 || properties.is_empty() {
            return None;
        }
        let required: HashSet<&str> = schema["required"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        let fields = properties
            .iter()
            .map(|(id, field)| Field::parse(id, field, required.contains(id.as_str())))
            .collect::<Option<Vec<_>>>()?;
        Some(Self { fields })
    }

    pub(super) fn questions(&self) -> Vec<Question> {
        self.fields
            .iter()
            .map(|field| field.question.clone())
            .collect()
    }

    pub(super) fn answer(&self, decision: &Decision) -> Result<Value, DriverError> {
        if decision.answers.is_empty() && decision.option_id.is_none() && decision.text.is_none() {
            return Ok(json!({"action": "decline"}));
        }
        let invalid =
            || DriverError::InvalidDecision("The answers do not match this ACP form.".into());
        if decision.option_id.is_some()
            || decision.text.is_some()
            || decision.answers.len() != self.fields.len()
        {
            return Err(invalid());
        }
        let mut content = Map::new();
        for field in &self.fields {
            let id = &field.question.id;
            let answers = decision.answers.get(id).ok_or_else(invalid)?;
            if !field.required && answers.len() == 1 && field.skip.as_ref() == answers.first() {
                continue;
            }
            if answers.is_empty() || (!field.question.multi_select && answers.len() != 1) {
                return Err(invalid());
            }
            let values = answers
                .iter()
                .map(|answer| {
                    if field.question.allow_custom
                        && !answer.trim().is_empty()
                        && answer.len() <= 8192
                    {
                        Some(Value::String(answer.clone()))
                    } else {
                        field.values.get(answer).cloned()
                    }
                })
                .collect::<Option<Vec<_>>>()
                .ok_or_else(invalid)?;
            let value = if field.question.multi_select {
                Value::Array(values)
            } else {
                values[0].clone()
            };
            content.insert(id.clone(), value);
        }
        Ok(json!({"action": "accept", "content": content}))
    }
}

impl Field {
    fn parse(id: &str, schema: &Value, required: bool) -> Option<Self> {
        let mut options = Vec::new();
        let mut values = HashMap::new();
        let multi_select = schema["type"] == "array";
        let choices = if multi_select {
            &schema["items"]
        } else {
            schema
        };
        let mut add = |label: &str, description: &str, value: Value| {
            if label.is_empty() || values.insert(label.to_owned(), value).is_some() {
                return None;
            }
            options.push(QuestionOption {
                label: label.to_owned(),
                description: description.to_owned(),
            });
            Some(())
        };
        match str_at(schema, "type") {
            "boolean" => {
                add("Yes", "", json!(true))?;
                add("No", "", json!(false))?;
            }
            "array" | "string" => {
                if let Some(entries) = choices["oneOf"]
                    .as_array()
                    .or_else(|| choices["anyOf"].as_array())
                {
                    for choice in entries {
                        let value = choice["const"].as_str()?;
                        let title = choice["title"].as_str().unwrap_or(value);
                        add(title, str_at(choice, "description"), json!(value))?;
                    }
                } else if let Some(entries) = choices["enum"].as_array() {
                    for entry in entries {
                        add(entry.as_str()?, "", entry.clone())?;
                    }
                } else if multi_select {
                    return None;
                }
            }
            _ => return None,
        }
        let allow_custom = str_at(schema, "type") == "string" && options.is_empty();
        let skip = (!required).then(|| {
            let mut label = "Skip this field".to_owned();
            while values.contains_key(&label) {
                label.push('.');
            }
            options.push(QuestionOption {
                label: label.clone(),
                description: String::new(),
            });
            label
        });
        let title = str_at(schema, "title");
        let question = Question {
            id: id.to_owned(),
            header: title.to_owned(),
            question: schema["description"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(if title.is_empty() { id } else { title })
                .to_owned(),
            options,
            multi_select,
            allow_custom,
        };
        Some(Self {
            question,
            values,
            required,
            skip,
        })
    }
}

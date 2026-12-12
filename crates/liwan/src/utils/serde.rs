use ::serde::{Deserialize, Serialize};
use schemars::JsonSchema;
use std::ops::Deref;

#[derive(Debug, Clone, Serialize, PartialEq, Eq, JsonSchema)]
#[schemars(with = "OneOrManyInput<T>")]
#[serde(transparent)]
pub struct OneOrMany<T>(Vec<T>);

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum OneOrManyInput<T> {
    One(T),
    Many(Vec<T>),
}

impl<T> Default for OneOrMany<T> {
    fn default() -> Self {
        Self(Vec::new())
    }
}

impl<T> From<Vec<T>> for OneOrMany<T> {
    fn from(values: Vec<T>) -> Self {
        Self(values)
    }
}

impl<T> Deref for OneOrMany<T> {
    type Target = [T];

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T> AsRef<[T]> for OneOrMany<T> {
    fn as_ref(&self) -> &[T] {
        &self.0
    }
}

impl<T> IntoIterator for OneOrMany<T> {
    type Item = T;
    type IntoIter = std::vec::IntoIter<T>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for OneOrMany<T> {
    fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(Self(match OneOrManyInput::deserialize(deserializer)? {
            OneOrManyInput::One(value) => vec![value],
            OneOrManyInput::Many(values) => values,
        }))
    }
}

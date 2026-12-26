// SPDX-FileCopyrightText: Copyright (c) 2025-2026 provide.io llc. All rights reserved.
// SPDX-License-Identifier: AGPL-3.0-or-later

//! The two declarative macros the schema is written with.

/// A setting with a fixed set of spellings.
macro_rules! literal {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident = $text:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
        pub enum $name {
            $( $(#[$vmeta])* #[doc = concat!("`", $text, "`")] $variant, )+
        }

        impl $name {
            pub(crate) const CHOICES: &'static [(&'static str, Self)] =
                &[ $( ($text, Self::$variant) ),+ ];

            /// The spelling in a config.
            #[must_use]
            pub fn as_str(self) -> &'static str {
                match self { $( Self::$variant => $text ),+ }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl $crate::serverconfig::field::Field for $name {
            fn read(
                value: &$crate::serverconfig::value::ConfigValue,
                _known: &$crate::serverconfig::session::ConnectorTypes,
            ) -> $crate::serverconfig::field::Read<Self> {
                $crate::serverconfig::field::read_choice(value, Self::CHOICES)
            }

            fn dump(&self) -> $crate::serverconfig::value::ConfigValue {
                $crate::serverconfig::value::ConfigValue::Str(self.as_str().to_owned())
            }
        }
    };
}

/// A table of settings: `field: Type = default`, with an optional
/// `=> check` that runs on a value that was given, an optional `rules` function
/// that runs once every setting has been read, and optional `notes`: fields that
/// are no settings, which begin empty.
macro_rules! model {
    (
        $(#[$meta:meta])*
        pub struct $name:ident {
            $(
                $(#[$fmeta:meta])*
                $field:ident : $ty:ty = $default:expr $( => $check:expr )?
            ),+ $(,)?
        }
        $( rules $rules:expr; )?
        $( notes { $( $(#[$nmeta:meta])* $note:ident : $nty:ty ),+ $(,)? } )?
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name {
            $( $(#[$fmeta])* pub $field: $ty, )+
            $( $( $(#[$nmeta])* pub $note: $nty, )+ )?
        }

        impl Default for $name {
            fn default() -> Self {
                #[allow(unused_mut)] // only a model with rules changes it
                let mut model = Self {
                    $( $field: $default, )+
                    $( $( $note: <$nty>::default(), )+ )?
                };
                // The rules also derive settings; no default breaks one.
                $( let _: Result<(), $crate::serverconfig::error::ErrorDetail> = $rules(&mut model); )?
                model
            }
        }

        impl $crate::serverconfig::field::Field for $name {
            fn read(
                value: &$crate::serverconfig::value::ConfigValue,
                known: &$crate::serverconfig::session::ConnectorTypes,
            ) -> $crate::serverconfig::field::Read<Self> {
                let mut reader =
                    $crate::serverconfig::field::Reader::new(value, stringify!($name), known)?;
                $(
                    let $field = reader.field(
                        stringify!($field),
                        || $default,
                        model!(@check $($check)?),
                    );
                )+
                let errors = reader.finish();
                let ($( Some($field), )+) = ($( $field, )+) else {
                    return Err(errors);
                };
                if !errors.is_empty() {
                    return Err(errors);
                }
                #[allow(unused_mut)] // only a model with rules changes it
                let mut model = Self {
                    $( $field, )+
                    $( $( $note: <$nty>::default(), )+ )?
                };
                $( $rules(&mut model).map_err(|error| vec![error])?; )?
                Ok(model)
            }

            fn dump(&self) -> $crate::serverconfig::value::ConfigValue {
                let mut table = $crate::serverconfig::value::Table::new();
                $( table.insert(
                    stringify!($field).to_owned(),
                    $crate::serverconfig::field::Field::dump(&self.$field),
                ); )+
                $crate::serverconfig::value::ConfigValue::Table(table)
            }
        }

        impl $name {
            /// Reads and checks the table, unset settings taking their
            /// defaults.
            ///
            /// # Errors
            ///
            /// [`ConfigError::Invalid`](crate::serverconfig::ConfigError::Invalid)
            /// with every refusal.
            pub fn from_value(
                value: &$crate::serverconfig::value::ConfigValue,
            ) -> Result<Self, $crate::serverconfig::error::ConfigError> {
                let known = $crate::serverconfig::session::ConnectorTypes::default();
                <Self as $crate::serverconfig::field::Field>::read(value, &known)
                    .map_err($crate::serverconfig::error::ConfigError::Invalid)
            }

            /// Every setting as a document. It holds the secrets in clear.
            #[must_use]
            pub fn to_value(&self) -> $crate::serverconfig::value::ConfigValue {
                $crate::serverconfig::field::Field::dump(self)
            }
        }
    };
    (@check) => { Ok };
    (@check $check:expr) => { $check };
}

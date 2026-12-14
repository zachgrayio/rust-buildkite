//! Conversion traits used by proc-macro `runtime!(...)` and `..spread` expansions.

use std::num::NonZeroU64;

use crate::{DependsOn, DependsOnList, DependsOnListItem, SelectFieldOption, SoftFail};

/// Converts a value yielded by `select { options: [..expr] }` into a [`SelectFieldOption`].
pub trait IntoSelectFieldOption {
    fn into_select_field_option(self) -> SelectFieldOption;
}

impl IntoSelectFieldOption for SelectFieldOption {
    fn into_select_field_option(self) -> SelectFieldOption {
        self
    }
}

impl<L: Into<String>, V: Into<String>> IntoSelectFieldOption for (L, V) {
    fn into_select_field_option(self) -> SelectFieldOption {
        SelectFieldOption::builder()
            .label(self.0.into())
            .value(self.1.into())
            .try_into()
            .expect("select option construction failed")
    }
}

/// Converts a value yielded by `depends_on: [..expr]` into a [`DependsOnListItem`].
pub trait IntoDependsOnItem {
    fn into_depends_on_item(self) -> DependsOnListItem;
}

impl IntoDependsOnItem for DependsOnListItem {
    fn into_depends_on_item(self) -> DependsOnListItem {
        self
    }
}

impl IntoDependsOnItem for String {
    fn into_depends_on_item(self) -> DependsOnListItem {
        DependsOnListItem::String(self)
    }
}

impl IntoDependsOnItem for &str {
    fn into_depends_on_item(self) -> DependsOnListItem {
        DependsOnListItem::String(self.to_string())
    }
}

impl IntoDependsOnItem for &String {
    fn into_depends_on_item(self) -> DependsOnListItem {
        DependsOnListItem::String(self.clone())
    }
}

/// Converts a value passed to `depends_on: runtime!(expr)` into `Option<DependsOn>`.
///
/// Bare collections (`Vec<T>`, `&[T]`) omit `depends_on` when empty. Wrapping in `Option` lets
/// callers distinguish omitting `depends_on` (`None`) from emitting an explicit empty
/// `depends_on: []` (`Some(vec![])` / `Some(&[][..])`).
pub trait IntoDependsOn {
    fn into_depends_on(self) -> Option<DependsOn>;
}

impl IntoDependsOn for DependsOn {
    fn into_depends_on(self) -> Option<DependsOn> {
        Some(self)
    }
}

impl IntoDependsOn for Option<DependsOn> {
    fn into_depends_on(self) -> Option<DependsOn> {
        self
    }
}

impl<T: IntoDependsOnItem> IntoDependsOn for Vec<T> {
    fn into_depends_on(self) -> Option<DependsOn> {
        if self.is_empty() {
            None
        } else {
            Some(DependsOn::DependsOnList(DependsOnList(
                self.into_iter()
                    .map(IntoDependsOnItem::into_depends_on_item)
                    .collect(),
            )))
        }
    }
}

impl<T: IntoDependsOnItem> IntoDependsOn for Option<Vec<T>> {
    fn into_depends_on(self) -> Option<DependsOn> {
        self.map(|deps| {
            DependsOn::DependsOnList(DependsOnList(
                deps.into_iter()
                    .map(IntoDependsOnItem::into_depends_on_item)
                    .collect(),
            ))
        })
    }
}

impl<T: Clone + IntoDependsOnItem> IntoDependsOn for &[T] {
    fn into_depends_on(self) -> Option<DependsOn> {
        if self.is_empty() {
            None
        } else {
            Some(DependsOn::DependsOnList(DependsOnList(
                self.iter()
                    .cloned()
                    .map(IntoDependsOnItem::into_depends_on_item)
                    .collect(),
            )))
        }
    }
}

impl<T: Clone + IntoDependsOnItem> IntoDependsOn for Option<&[T]> {
    fn into_depends_on(self) -> Option<DependsOn> {
        self.map(|deps| {
            DependsOn::DependsOnList(DependsOnList(
                deps.iter()
                    .cloned()
                    .map(IntoDependsOnItem::into_depends_on_item)
                    .collect(),
            ))
        })
    }
}

impl<T: IntoDependsOnItem, const N: usize> IntoDependsOn for [T; N] {
    fn into_depends_on(self) -> Option<DependsOn> {
        if N == 0 {
            None
        } else {
            Some(DependsOn::DependsOnList(DependsOnList(
                self.into_iter()
                    .map(IntoDependsOnItem::into_depends_on_item)
                    .collect(),
            )))
        }
    }
}

impl<T: IntoDependsOnItem, const N: usize> IntoDependsOn for Option<[T; N]> {
    fn into_depends_on(self) -> Option<DependsOn> {
        self.map(|deps| {
            DependsOn::DependsOnList(DependsOnList(
                deps.into_iter()
                    .map(IntoDependsOnItem::into_depends_on_item)
                    .collect(),
            ))
        })
    }
}

impl<T: Clone + IntoDependsOnItem> IntoDependsOn for &Vec<T> {
    fn into_depends_on(self) -> Option<DependsOn> {
        self.as_slice().into_depends_on()
    }
}

/// Converts a value passed to optional string fields (`condition`, `env` values, etc.)
/// via `runtime!(expr)` into `Option<String>`.
pub trait IntoOptionalString {
    fn into_optional_string(self) -> Option<String>;
}

impl IntoOptionalString for String {
    fn into_optional_string(self) -> Option<String> {
        Some(self)
    }
}

impl IntoOptionalString for &str {
    fn into_optional_string(self) -> Option<String> {
        Some(self.to_string())
    }
}

impl IntoOptionalString for &String {
    fn into_optional_string(self) -> Option<String> {
        Some(self.clone())
    }
}

impl IntoOptionalString for Option<String> {
    fn into_optional_string(self) -> Option<String> {
        self
    }
}

impl IntoOptionalString for Option<&str> {
    fn into_optional_string(self) -> Option<String> {
        self.map(str::to_string)
    }
}

impl IntoOptionalString for Option<&String> {
    fn into_optional_string(self) -> Option<String> {
        self.cloned()
    }
}

impl IntoOptionalString for &Option<String> {
    fn into_optional_string(self) -> Option<String> {
        self.clone()
    }
}

impl IntoOptionalString for &Option<&str> {
    fn into_optional_string(self) -> Option<String> {
        self.map(str::to_string)
    }
}

/// Converts a value passed to `timeout_in_minutes: runtime!(expr)` into `Option<NonZeroU64>`.
pub trait IntoTimeout {
    fn into_timeout(self) -> Option<NonZeroU64>;
}

impl IntoTimeout for NonZeroU64 {
    fn into_timeout(self) -> Option<NonZeroU64> {
        Some(self)
    }
}

impl IntoTimeout for Option<NonZeroU64> {
    fn into_timeout(self) -> Option<NonZeroU64> {
        self
    }
}

impl IntoTimeout for u64 {
    fn into_timeout(self) -> Option<NonZeroU64> {
        Some(NonZeroU64::new(self).expect("timeout_in_minutes must be > 0"))
    }
}

impl IntoTimeout for Option<u64> {
    fn into_timeout(self) -> Option<NonZeroU64> {
        self.map(|n| NonZeroU64::new(n).expect("timeout_in_minutes must be > 0"))
    }
}

impl IntoTimeout for u32 {
    fn into_timeout(self) -> Option<NonZeroU64> {
        u64::from(self).into_timeout()
    }
}

impl IntoTimeout for Option<u32> {
    fn into_timeout(self) -> Option<NonZeroU64> {
        self.map(u64::from).into_timeout()
    }
}

impl IntoTimeout for usize {
    fn into_timeout(self) -> Option<NonZeroU64> {
        (self as u64).into_timeout()
    }
}

impl IntoTimeout for Option<usize> {
    fn into_timeout(self) -> Option<NonZeroU64> {
        self.map(|n| n as u64).into_timeout()
    }
}

/// Converts a value passed to `concurrency: runtime!(expr)` into `Option<i64>`.
pub trait IntoConcurrency {
    fn into_concurrency(self) -> Option<i64>;
}

impl IntoConcurrency for i64 {
    fn into_concurrency(self) -> Option<i64> {
        Some(self)
    }
}

impl IntoConcurrency for Option<i64> {
    fn into_concurrency(self) -> Option<i64> {
        self
    }
}

impl IntoConcurrency for i32 {
    fn into_concurrency(self) -> Option<i64> {
        Some(i64::from(self))
    }
}

impl IntoConcurrency for Option<i32> {
    fn into_concurrency(self) -> Option<i64> {
        self.map(i64::from)
    }
}

impl IntoConcurrency for u32 {
    fn into_concurrency(self) -> Option<i64> {
        Some(i64::from(self))
    }
}

impl IntoConcurrency for Option<u32> {
    fn into_concurrency(self) -> Option<i64> {
        self.map(i64::from)
    }
}

impl IntoConcurrency for u64 {
    fn into_concurrency(self) -> Option<i64> {
        Some(i64::try_from(self).expect("concurrency overflows i64"))
    }
}

impl IntoConcurrency for Option<u64> {
    fn into_concurrency(self) -> Option<i64> {
        self.map(|n| i64::try_from(n).expect("concurrency overflows i64"))
    }
}

impl IntoConcurrency for usize {
    fn into_concurrency(self) -> Option<i64> {
        Some(i64::try_from(self).expect("concurrency overflows i64"))
    }
}

impl IntoConcurrency for Option<usize> {
    fn into_concurrency(self) -> Option<i64> {
        self.map(|n| i64::try_from(n).expect("concurrency overflows i64"))
    }
}

/// Converts a value passed to `soft_fail: runtime!(expr)` into `Option<SoftFail>`.
pub trait IntoSoftFail {
    fn into_soft_fail(self) -> Option<SoftFail>;
}

impl IntoSoftFail for bool {
    fn into_soft_fail(self) -> Option<SoftFail> {
        self.then_some(SoftFail::Boolean(true))
    }
}

impl IntoSoftFail for Option<bool> {
    fn into_soft_fail(self) -> Option<SoftFail> {
        self.and_then(IntoSoftFail::into_soft_fail)
    }
}

impl IntoSoftFail for SoftFail {
    fn into_soft_fail(self) -> Option<SoftFail> {
        Some(self)
    }
}

impl IntoSoftFail for Option<SoftFail> {
    fn into_soft_fail(self) -> Option<SoftFail> {
        self
    }
}

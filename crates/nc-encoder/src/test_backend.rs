//! The answers of the engine's unit-test backends (inert stand-ins for a
//! codec) to the `CodecBackend` items every backend must give, in groups, so
//! each test backend writes out only what its test is about.
//!
//! `inert_hooks!(families, square, filters)` inside an `impl CodecBackend`.

/// Expand the named answer groups (see the module doc).
macro_rules! inert_hooks {
    (families) => {
        const COMPOUND: $crate::Support = $crate::Support::Unsupported("test backend");
        const PRIMARY_PAIR: $crate::Support = $crate::Support::Unsupported("test backend");
    };
    (square) => {
        const RECTANGULAR_LEAVES: $crate::Support = $crate::Support::Unsupported("test backend");
    };
    (filters) => {
        fn row_filter(&self) -> Option<$crate::RowFilter> {
            None
        }

        fn filter_frame(&mut self, _: &mut nc_common::SourceFetch<'_>, _: &mut nc_common::Picture) {}
    };
    ($($group:ident),+ $(,)?) => {
        $($crate::test_backend::inert_hooks!($group);)+
    };
}

pub(crate) use inert_hooks;

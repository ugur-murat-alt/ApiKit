//! Without the `websocket-compression` feature the same questions have constant
//! answers, so the wire and the operation socket have a single shape.
pub(crate) mod deflate {
    use super::super::{
        capacity::{Charge, Memory},
        wire::{Received, Turn},
        ConnectionError,
    };
    use axum::{
        body::Bytes,
        http::{HeaderMap, HeaderValue},
    };
    use std::{
        sync::Arc,
        task::{Context, Poll},
        time::Duration,
    };

    pub(crate) fn answer(_: &HeaderMap) -> Option<HeaderValue> {
        None
    }

    enum Never {}

    pub(crate) struct Inflating(Never);

    impl Inflating {
        pub(crate) fn new(
            _: Bytes,
            _: Option<Arc<Charge>>,
            _: usize,
            _: Duration,
            _: &Arc<Memory>,
        ) -> Self {
            unreachable!("no client was told that messages may be compressed")
        }

        #[cfg_attr(not(feature = "operations"), allow(dead_code))]
        pub(crate) fn is_waiting(&self) -> bool {
            match self.0 {}
        }

        #[cfg(feature = "operations")]
        pub(crate) fn pause(&mut self) {
            match self.0 {}
        }

        pub(crate) fn resume(&mut self, _: Duration) {
            match self.0 {}
        }

        pub(crate) fn arrived(&self) -> usize {
            match self.0 {}
        }

        pub(crate) fn poll(
            &mut self,
            _: &Context<'_>,
            _: &mut Turn,
        ) -> Poll<Result<Received, ConnectionError>> {
            match self.0 {}
        }
    }
}

#[cfg_attr(not(feature = "operations"), allow(dead_code))]
pub(crate) mod packed {
    use super::super::wire::Utf8Bytes;
    use axum::body::Bytes;
    use std::sync::Arc;

    pub(crate) enum Packer {}

    impl Packer {
        pub(crate) fn min_bytes(&self) -> usize {
            match *self {}
        }
    }

    #[derive(Clone)]
    pub(crate) struct Text {
        pub(crate) plain: Utf8Bytes,
    }

    impl From<Utf8Bytes> for Text {
        fn from(plain: Utf8Bytes) -> Self {
            Self { plain }
        }
    }

    impl Text {
        pub(crate) fn own(self, _: bool) -> Self {
            self
        }

        #[cfg(feature = "live")]
        pub(crate) fn shared(self, _: bool) -> Self {
            self
        }

        pub(crate) fn may_be_packed(&self) -> bool {
            false
        }

        #[cfg(feature = "live")]
        pub(crate) fn first_packing(&self, _: Option<usize>) -> Option<usize> {
            None
        }
    }

    pub(crate) enum Packing {}

    impl Packing {
        pub(crate) fn new(packer: &Arc<Packer>, _: Text) -> Result<Self, Text> {
            match **packer {}
        }

        pub(crate) fn next(&mut self) -> Option<Bytes> {
            match *self {}
        }

        pub(crate) fn is_done(&self) -> bool {
            match *self {}
        }

        pub(crate) fn plain(&self) -> Utf8Bytes {
            match *self {}
        }

        pub(crate) fn saved(&self) -> usize {
            match *self {}
        }
    }
}

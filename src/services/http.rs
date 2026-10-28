use std::time::Duration;
use ureq::unversioned::transport::{Buffers, ConnectionDetails, Connector, NextTimeout, Transport};
#[derive(Debug)]
pub(crate) struct IdleCap {
    pub(crate) cap: Duration,
}
#[derive(Debug)]
pub(crate) struct Capped<T> {
    inner: T,
    cap: Duration,
}
fn cap(mut value: NextTimeout, limit: Duration) -> NextTimeout {
    value.after = cap_duration(value.after, limit);
    value
}
fn cap_duration(
    value: ureq::unversioned::transport::time::Duration,
    limit: Duration,
) -> ureq::unversioned::transport::time::Duration {
    value.min(ureq::unversioned::transport::time::Duration::Exact(limit))
}
impl<In: Transport> Connector<In> for IdleCap {
    type Out = Capped<In>;
    fn connect(
        &self,
        _: &ConnectionDetails,
        chained: Option<In>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        Ok(chained.map(|inner| Capped {
            inner,
            cap: self.cap,
        }))
    }
}
impl<T: Transport> Transport for Capped<T> {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }
    fn transmit_output(&mut self, n: usize, t: NextTimeout) -> Result<(), ureq::Error> {
        self.inner.transmit_output(n, cap(t, self.cap))
    }
    fn await_input(&mut self, t: NextTimeout) -> Result<bool, ureq::Error> {
        self.inner.await_input(cap(t, self.cap))
    }
    fn is_open(&mut self) -> bool {
        self.inner.is_open()
    }
    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}

#[cfg(test)]
#[path = "../../tests/unit/services/http.rs"]
mod tests;

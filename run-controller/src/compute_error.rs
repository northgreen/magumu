pub(crate) fn map(error: composition_compat::Error) -> crate::Error {
    crate::Error::Compute(error.into())
}

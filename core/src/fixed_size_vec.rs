use smallvec::SmallVec;

pub struct FixedSizeSmallVec<T, const INLINE: usize>(SmallVec<T, INLINE>);

impl<T, const INLINE: usize> FixedSizeSmallVec<T, INLINE> {
    pub fn new() -> Self {
        Self(SmallVec::new())
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self(SmallVec::with_capacity(capacity))
    }

    pub fn push(&mut self, value: T) {
        let ptr = self.0.as_ptr();
        self.0.push(value);
        assert_eq!(self.0.as_ptr(), ptr);
    }
}

impl<T, const INLINE: usize> AsRef<SmallVec<T, INLINE>> for FixedSizeSmallVec<T, INLINE> {
    fn as_ref(&self) -> &SmallVec<T, INLINE> {
        &self.0
    }
}

impl<T, const INLINE: usize> From<SmallVec<T, INLINE>> for FixedSizeSmallVec<T, INLINE> {
    fn from(value: SmallVec<T, INLINE>) -> Self {
        Self(value)
    }
}

pub struct FixedSizeVec<T>(Vec<T>);

impl<T> FixedSizeVec<T> {
    pub fn new(capacity: usize) -> Self {
        Self(Vec::with_capacity(capacity))
    }

    pub fn push(&mut self, value: T) {
        let ptr = self.0.as_ptr();
        self.0.push(value);
        assert_eq!(self.0.as_ptr(), ptr);
    }
}

impl<T> AsRef<Vec<T>> for FixedSizeVec<T> {
    fn as_ref(&self) -> &Vec<T> {
        &self.0
    }
}

impl<T> From<Vec<T>> for FixedSizeVec<T> {
    fn from(value: Vec<T>) -> Self {
        Self(value)
    }
}

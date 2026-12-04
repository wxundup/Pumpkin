//! Reads a 26.3 packet and writes the older client's packet next to it.

/// The packet did not have the shape the server's own version gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Malformed;

pub type Res<T> = Result<T, Malformed>;

/// Looks an id up in generated `(first source id, count, first target id)` runs.
#[must_use]
pub fn lookup(runs: &[(u32, u32, u32)], id: i32) -> Option<i32> {
    let id = u32::try_from(id).ok()?;
    let index = runs
        .partition_point(|&(start, _, _)| start <= id)
        .checked_sub(1)?;
    let &(start, count, target) = runs.get(index)?;
    (id - start < count).then(|| (target + (id - start)) as i32)
}

/// A cursor over the input and the output written so far.
pub struct Tx<'a> {
    pub input: &'a [u8],
    pub out: Vec<u8>,
}

impl<'a> Tx<'a> {
    #[must_use]
    pub fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            out: Vec::with_capacity(input.len() + 8),
        }
    }

    /// Takes `n` bytes off the input without writing them.
    pub const fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        if n > self.input.len() {
            return Err(Malformed);
        }
        let (head, tail) = self.input.split_at(n);
        self.input = tail;
        Ok(head)
    }

    pub fn read_u8(&mut self) -> Res<u8> {
        self.take(1)?.first().copied().ok_or(Malformed)
    }

    pub fn read_bool(&mut self) -> Res<bool> {
        Ok(self.read_u8()? != 0)
    }

    pub fn read_var_int(&mut self) -> Res<i32> {
        let mut value = 0u32;
        for shift in (0..35).step_by(7) {
            let byte = self.read_u8()?;
            value |= u32::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value as i32);
            }
        }
        Err(Malformed)
    }

    /// A length or count. Never negative and never more than the input could hold.
    pub fn read_len(&mut self) -> Res<usize> {
        let len = usize::try_from(self.read_var_int()?).map_err(|_| Malformed)?;
        if len > self.input.len() {
            return Err(Malformed);
        }
        Ok(len)
    }

    pub fn read_i32(&mut self) -> Res<i32> {
        let bytes = self.take(4)?;
        Ok(i32::from_be_bytes(bytes.try_into().map_err(|_| Malformed)?))
    }

    pub fn read_f32(&mut self) -> Res<f32> {
        Ok(f32::from_bits(self.read_i32()? as u32))
    }

    pub fn read_string(&mut self) -> Res<&'a str> {
        let len = self.read_len()?;
        std::str::from_utf8(self.take(len)?).map_err(|_| Malformed)
    }

    pub fn put(&mut self, bytes: &[u8]) {
        self.out.extend_from_slice(bytes);
    }

    pub fn put_u8(&mut self, value: u8) {
        self.out.push(value);
    }

    pub fn put_var_int(&mut self, value: i32) {
        put_var_int(&mut self.out, value);
    }

    pub fn put_string(&mut self, value: &str) {
        self.put_var_int(value.len() as i32);
        self.put(value.as_bytes());
    }

    pub fn copy(&mut self, n: usize) -> Res<&'a [u8]> {
        let bytes = self.take(n)?;
        self.out.extend_from_slice(bytes);
        Ok(bytes)
    }

    pub fn copy_u8(&mut self) -> Res<u8> {
        let value = self.read_u8()?;
        self.out.push(value);
        Ok(value)
    }

    pub fn copy_bool(&mut self) -> Res<bool> {
        Ok(self.copy_u8()? != 0)
    }

    pub fn copy_var_int(&mut self) -> Res<i32> {
        let value = self.read_var_int()?;
        self.put_var_int(value);
        Ok(value)
    }

    pub fn copy_len(&mut self) -> Res<usize> {
        let len = self.read_len()?;
        self.put_var_int(len as i32);
        Ok(len)
    }

    pub fn copy_var_long(&mut self) -> Res<()> {
        for _ in 0..10 {
            if self.copy_u8()? & 0x80 == 0 {
                return Ok(());
            }
        }
        Err(Malformed)
    }

    pub fn copy_string(&mut self) -> Res<&'a str> {
        let value = self.read_string()?;
        self.put_string(value);
        Ok(value)
    }

    /// A length-prefixed byte array.
    pub fn copy_byte_array(&mut self) -> Res<&'a [u8]> {
        let len = self.copy_len()?;
        self.copy(len)
    }

    pub fn copy_rest(&mut self) {
        self.out.extend_from_slice(self.input);
        self.input = &[];
    }

    /// Reads an id, maps it through `runs` and writes it. `None` when the client has no such id.
    pub fn map_var_int(&mut self, runs: &[(u32, u32, u32)]) -> Res<Option<i32>> {
        let id = self.read_var_int()?;
        let mapped = lookup(runs, id);
        if let Some(mapped) = mapped {
            self.put_var_int(mapped);
        }
        Ok(mapped)
    }

    /// Like [`Self::map_var_int`] for ids that always have a stand-in.
    pub fn map_id(&mut self, runs: &[(u32, u32, u32)]) -> Res<i32> {
        self.map_var_int(runs)?.ok_or(Malformed)
    }

    /// A nameless network NBT tag, such as a text component.
    pub fn copy_nbt(&mut self) -> Res<()> {
        let start = self.input;
        let kind = self.read_u8()?;
        self.skip_nbt_payload(kind, 0)?;
        let len = start.len() - self.input.len();
        self.out
            .extend_from_slice(start.get(..len).ok_or(Malformed)?);
        Ok(())
    }

    /// Takes a nameless NBT tag off the input without writing it.
    pub fn skip_nbt(&mut self) -> Res<()> {
        let kind = self.read_u8()?;
        self.skip_nbt_payload(kind, 0)
    }

    fn skip_nbt_payload(&mut self, kind: u8, depth: u32) -> Res<()> {
        if depth > 512 {
            return Err(Malformed);
        }
        match kind {
            0 => {}
            1 => drop(self.take(1)?),
            2 => drop(self.take(2)?),
            3 | 5 => drop(self.take(4)?),
            4 | 6 => drop(self.take(8)?),
            7 | 11 | 12 => {
                let width = match kind {
                    7 => 1,
                    11 => 4,
                    _ => 8,
                };
                let len = usize::try_from(self.read_i32()?).map_err(|_| Malformed)?;
                self.take(len.checked_mul(width).ok_or(Malformed)?)?;
            }
            8 => {
                let bytes = self.take(2)?;
                let len = u16::from_be_bytes(bytes.try_into().map_err(|_| Malformed)?);
                self.take(usize::from(len))?;
            }
            9 => {
                let element = self.read_u8()?;
                let len = usize::try_from(self.read_i32()?).map_err(|_| Malformed)?;
                if len > self.input.len() && element != 0 {
                    return Err(Malformed);
                }
                for _ in 0..len {
                    self.skip_nbt_payload(element, depth + 1)?;
                }
            }
            10 => loop {
                let element = self.read_u8()?;
                if element == 0 {
                    break;
                }
                let bytes = self.take(2)?;
                let len = u16::from_be_bytes(bytes.try_into().map_err(|_| Malformed)?);
                self.take(usize::from(len))?;
                self.skip_nbt_payload(element, depth + 1)?;
            },
            _ => return Err(Malformed),
        }
        Ok(())
    }

    /// A boolean and, when it is set, the value `f` copies.
    pub fn copy_optional(&mut self, f: impl FnOnce(&mut Self) -> Res<()>) -> Res<()> {
        if self.copy_bool()? {
            f(self)?;
        }
        Ok(())
    }

    /// A count and that many values.
    pub fn copy_list(&mut self, mut f: impl FnMut(&mut Self) -> Res<()>) -> Res<()> {
        for _ in 0..self.copy_len()? {
            f(self)?;
        }
        Ok(())
    }
}

impl Tx<'_> {
    /// Runs `f` on the rest of the input with an output of its own and returns what it wrote.
    pub fn sub<R>(&mut self, f: impl FnOnce(&mut Self) -> Res<R>) -> Res<(R, Vec<u8>)> {
        let mut sub = Self::new(self.input);
        let result = f(&mut sub)?;
        self.input = sub.input;
        Ok((result, sub.out))
    }

    pub fn read_u64(&mut self) -> Res<u64> {
        let bytes = self.take(8)?;
        Ok(bytes
            .iter()
            .fold(0, |value, byte| value << 8 | u64::from(*byte)))
    }

    pub fn read_var_long(&mut self) -> Res<u64> {
        let mut value = 0;
        for shift in (0..70).step_by(7) {
            let byte = self.read_u8()?;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err(Malformed)
    }

    pub fn put_var_long(&mut self, mut value: u64) {
        while value >= 0x80 {
            self.out.push(value as u8 | 0x80);
            value >>= 7;
        }
        self.out.push(value as u8);
    }

    /// A list whose values `f` may leave out: `f` returns whether it wrote one.
    pub fn filter_list(&mut self, mut f: impl FnMut(&mut Self) -> Res<bool>) -> Res<()> {
        let mut kept = 0;
        let mut body = Vec::new();
        for _ in 0..self.read_len()? {
            let (keep, value) = self.sub(&mut f)?;
            if keep {
                kept += 1;
                body.extend_from_slice(&value);
            }
        }
        self.put_var_int(kept);
        self.put(&body);
        Ok(())
    }
}

pub fn put_var_int(out: &mut Vec<u8>, value: i32) {
    let mut value = value as u32;
    loop {
        if value & !0x7f == 0 {
            out.push(value as u8);
            return;
        }
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookup_follows_runs_and_gaps() {
        let runs = [(0, 3, 0), (4, 2, 3), (9, 1, 1)];
        assert_eq!(lookup(&runs, 2), Some(2));
        assert_eq!(lookup(&runs, 3), None);
        assert_eq!(lookup(&runs, 5), Some(4));
        assert_eq!(lookup(&runs, 9), Some(1));
        assert_eq!(lookup(&runs, 10), None);
        assert_eq!(lookup(&runs, -1), None);
    }

    #[test]
    fn var_int_round_trips() {
        for value in [0, 1, 127, 128, 25565, i32::MAX, -1] {
            let mut out = Vec::new();
            put_var_int(&mut out, value);
            let mut tx = Tx::new(&out);
            assert_eq!(tx.read_var_int(), Ok(value));
            assert!(tx.input.is_empty());
        }
    }

    #[test]
    fn nbt_is_copied_whole() {
        // {"a": [1b, 2b], "b": "hi"} followed by one more byte.
        let nbt = [
            10, 9, 0, 1, b'a', 1, 0, 0, 0, 2, 1, 2, 8, 0, 1, b'b', 0, 2, b'h', b'i', 0, 42,
        ];
        let mut tx = Tx::new(&nbt);
        assert_eq!(tx.copy_nbt(), Ok(()));
        assert_eq!(tx.input, &[42]);
        assert_eq!(tx.out, &nbt[..nbt.len() - 1]);
    }

    #[test]
    fn short_input_is_malformed() {
        assert_eq!(Tx::new(&[0x80]).read_var_int(), Err(Malformed));
        assert_eq!(Tx::new(&[5, b'a']).read_string(), Err(Malformed));
        assert_eq!(Tx::new(&[10, 8, 0, 1]).copy_nbt(), Err(Malformed));
    }
}

use super::{Arg, Code, Device, Memory, Place, Result, WordCell};

impl Memory {
    /// Try the LD BMOV/FMOV path for contiguous physical words. A declined
    /// span leaves memory untouched and is evaluated by the general path.
    pub(crate) fn try_physical_word_block(
        &mut self,
        source: &Arg,
        dest: &Arg,
        count: u16,
        fill: bool,
    ) -> Result<bool> {
        if count < 2 {
            return Ok(false);
        }
        let Some((area, start)) = self.physical_word_span(dest, count, true) else {
            return Ok(false);
        };
        if fill {
            let value = self.read(source)?.integer()? as u16;
            self.words
                .fill_range(&area, start, usize::from(count), WordCell::Number(value));
        } else {
            let Some((source_area, source_start)) = self.physical_word_span(source, count, false)
            else {
                return Ok(false);
            };
            // Read the complete source before changing any destination word,
            // including when a later source cell contains an opaque value.
            let mut values = Vec::with_capacity(usize::from(count));
            for offset in 0..u32::from(count) {
                values.push(
                    self.read_words(&source_area, source_start + offset, false)?
                        .number()? as u16,
                );
            }
            self.words
                .write_range(&area, start, &values, WordCell::Number);
        }
        Ok(true)
    }

    fn physical_word_span(&self, arg: &Arg, count: u16, writing: bool) -> Option<Device> {
        let tail = u32::from(count).checked_sub(1)?;
        if arg.code != Code::Word {
            return None;
        }
        if let Place::Word((area, start)) = &arg.place {
            start.checked_add(tail)?;
            let (area, start) = self.device_cell(area, *start, u32::from(count)).ok()?;
            return Some((area.into(), start));
        }

        let end = self.resolve_word_address(&arg.word_at(tail).ok()?).ok()?;
        let first = self.resolve_word_address(arg).ok()?;
        let (Place::Word((last_area, last)), Place::Word((area, start))) = (end.place, first.place)
        else {
            return None;
        };
        if area != last_area || start.checked_add(tail)? != last {
            return None;
        }
        let (area, start) = self.device_cell(&area, start, u32::from(count)).ok()?;
        let last = start + tail;
        if writing {
            // An indexed or indirect target is resolved afresh per word by
            // the general path. Only batch writes that cannot change it.
            if area == "Z" {
                return None;
            }
            if let Place::Indirect(pointer, _) = &arg.place {
                if !matches!(
                    pointer.place,
                    Place::Word(_) | Place::Indexed { word: true, .. }
                ) {
                    return None;
                }
                let Place::Word((pointer_area, pointer_start)) =
                    self.resolve_word_address(pointer).ok()?.place
                else {
                    return None;
                };
                let (pointer_area, pointer_start) = self.device_cell(&pointer_area, pointer_start, 2).ok()?;
                if pointer_area == area
                    && pointer_start <= last
                    && start <= pointer_start.checked_add(1)?
                {
                    return None;
                }
            }
        }
        Some((area.into(), start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::address_cells::Address;
    use std::sync::Arc;

    fn arg(raw: &str, code: &str) -> Arg {
        Arg::parse(raw, code, false).unwrap()
    }

    fn indirect(memory: &mut Memory, pointer: &str, device: &str) -> Arg {
        let pointer = arg(pointer, "A32");
        memory
            .write_address(
                &pointer,
                &Arc::new(Address {
                    base: device.into(),
                    offset: 0,
                }),
            )
            .unwrap();
        Arg {
            place: Place::Indirect(Box::new(pointer), 0),
            code: Code::Word,
        }
    }

    #[test]
    fn stages_all_source_words_before_an_overlapping_indirect_write() {
        let mut memory = Memory::default();
        let dest = indirect(&mut memory, "R0", "D63");
        for (address, value) in [(62, 10), (63, 20), (64, 30)] {
            memory.words.insert("D", address, WordCell::Number(value));
        }
        let source = Arg {
            place: Place::Indexed {
                base: ("D".into(), 61),
                register: 0,
                word: true,
                long: false,
            },
            code: Code::Word,
        };
        memory.words.insert("Z", 0, WordCell::Number(1));
        assert!(memory
            .try_physical_word_block(&source, &dest, 3, false)
            .unwrap());
        assert_eq!(
            [63, 64, 65].map(|i| memory.read_words("D", i, false).unwrap().number().unwrap()),
            [10, 20, 30]
        );

        indirect(&mut memory, "D64", "D0");
        let before = memory.digest();
        assert_eq!(
            memory.try_physical_word_block(&source, &dest, 3, false),
            Err("opaque_value_split: D64".into())
        );
        assert_eq!(memory.digest(), before);
    }

    #[test]
    fn falls_back_when_an_indirect_move_can_overwrite_its_pointer() {
        let mut memory = Memory::default();
        let dest = indirect(&mut memory, "R0", "R0");
        let source = arg("D1", "A16");
        assert!(!memory
            .try_physical_word_block(&source, &dest, 2, false)
            .unwrap());
        assert!(memory.read_address(&arg("R0", "A32")).unwrap().is_some());
    }

    #[test]
    fn falls_back_when_an_indexed_write_can_change_an_index_register() {
        let mut memory = Memory::default();
        let dest = Arg {
            place: Place::Indexed {
                base: ("Z".into(), 0),
                register: 0,
                word: true,
                long: false,
            },
            code: Code::Word,
        };
        assert!(!memory
            .try_physical_word_block(&arg("D1", "A16"), &dest, 2, true)
            .unwrap());
    }
}

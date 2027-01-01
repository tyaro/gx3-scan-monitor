//! ST expressions call project functions on private typed rows. FBD FUNCALL
//! and FB instances continue to use their bound addresses in device memory.
use super::chained::Held;
use super::{Compiler, Result, StProgram};
use crate::fc_trace::{self, Reading};
use crate::memory::{text_head, Arg, Code, Memory, Scalar, TextHead, TransferValue, UnwrittenValue};
use crate::st_expression::Expression;
use gx3sim_ir::fbd::StContext;
use gx3sim_ir::LabelShapes;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

const MAX_CALL_DEPTH: usize = 32;

pub(crate) enum Address {
    Shared(Arg),
    Indexed {
        base: String,
        index: Box<Expression>,
        first: i64,
        count: i64,
        code: &'static str,
    },
    Row(i64, Code),
    WideRow(i64),
    Chained(Box<super::chained::Chained>),
}

impl Address {
    /// The cell `offset` elements after this array element.
    pub(super) fn element(&self, memory: &mut impl StMemory, offset: i64) -> Result<Arg> {
        match self {
            Self::Indexed { index, .. } => {
                let index = index.read(memory)?.integer()? + offset;
                self.element_at(index)
            }
            Self::Chained(chained) => chained.element(memory, offset),
            _ => Err("ST array element required".into()),
        }
    }

    /// The values of the calculated indexes, for an element written after a call that may change them.
    pub(super) fn calculated_indexes(&self, memory: &mut impl StMemory) -> Result<Vec<Held>> {
        match self {
            Self::Indexed { index, .. } => {
                Ok(vec![super::chained::calculated_index(index, memory)?])
            }
            Self::Chained(chained) => chained.calculated(memory),
            _ => Ok(Vec::new()),
        }
    }

    /// The element named by the index values `calculated_indexes` gave earlier.
    pub(super) fn element_with(
        &self,
        memory: &mut impl StMemory,
        calculated: &[Held],
    ) -> Result<Arg> {
        match (self, calculated) {
            (Self::Indexed { index, .. }, [held]) => {
                let index = held.index(index, memory)?;
                self.element_at(index)
            }
            (Self::Chained(chained), _) => chained.element_with(memory, 0, calculated),
            (Self::Shared(arg), _) => Ok(arg.clone()),
            _ => self.element(memory, 0),
        }
    }

    fn element_at(&self, index: i64) -> Result<Arg> {
        match self {
            Self::Indexed { base, first, count, code, .. } => {
                if !index
                    .checked_sub(*first)
                    .is_some_and(|offset| (0..*count).contains(&offset))
                {
                    return Err(format!("index_out_of_range: {base}[{index}]"));
                }
                let index = i32::try_from(index).map_err(|_| format!("index_out_of_range: {base}[{index}]"))?;
                let key = crate::memory::element_key(base, index);
                Arg::parse(&key, code, false)
            }
            _ => Err("ST array element required".into()),
        }
    }

    /// The cell this names now, in shared memory or in the frame of a function.
    pub(crate) fn cell(&self, memory: &mut impl StMemory) -> Result<Cow<'_, Arg>> {
        match self {
            Self::Shared(arg) => Ok(Cow::Borrowed(arg)),
            Self::Row(..) | Self::WideRow(_) => Err("ST row outside function".into()),
            Self::Indexed { .. } | Self::Chained(_) => Ok(Cow::Owned(self.element(memory, 0)?)),
        }
    }

    pub(crate) fn shared(&self, memory: &mut Memory) -> Result<Cow<'_, Arg>> {
        self.cell(memory)
    }
}

pub(crate) trait StMemory {
    fn load(&mut self, addr: &Address) -> Result<Scalar>;
    fn store(&mut self, addr: &Address, value: Scalar) -> Result<()>;
    /// Read or write a cell that an address was resolved to.
    fn load_cell(&mut self, cell: &Arg) -> Result<TransferValue>;
    fn store_cell(&mut self, cell: &Arg, value: TransferValue) -> Result<()>;

    fn skip_operation_error(&mut self, _error: &str, _statement: usize) -> bool {
        false
    }

    fn load_transfer(&mut self, addr: &Address) -> Result<TransferValue> {
        Ok(TransferValue::Scalar(self.load(addr)?))
    }

    fn store_transfer(&mut self, addr: &Address, value: TransferValue) -> Result<()> {
        self.store(addr, value.scalar()?)
    }

    /// The devices of the CPU, which a function uses too.
    fn devices(&mut self) -> Option<&mut Memory> {
        self.shared_memory().ok()
    }

    fn shared_memory(&mut self) -> Result<&mut Memory> {
        Err("ST nonlocal function call in private frame".into())
    }

    fn load_text(&mut self, addr: &Address) -> Result<Vec<u8>> {
        let memory = self.shared_memory()?;
        let arg = addr.shared(memory)?;
        memory.read_text(&arg)
    }

    fn load_text_head(&mut self, addr: &Address) -> Result<TextHead> {
        let memory = self.shared_memory()?;
        let arg = addr.shared(memory)?;
        memory.read_text_head(&arg)
    }

    fn write_text(&mut self, addr: &Address, bytes: Vec<u8>, capacity: usize) -> Result<()> {
        let memory = self.shared_memory()?;
        let arg = addr.shared(memory)?;
        memory.write_text_with_limit(&arg, bytes, capacity)
    }

    fn copy_text(&mut self, source: &Address, target: &Address, capacity: usize) -> Result<()> {
        let value = self.load_text(source)?;
        self.write_text(target, value, capacity)
    }

    fn copy_value(&mut self, source: &Address, target: &Address) -> Result<()> {
        let value = self.load_transfer(source)?;
        self.store_transfer(target, value)
    }

    fn load_wide(&mut self, _row: i64) -> Result<Vec<u16>> {
        Err("ST WSTRING outside function frame".into())
    }

    fn write_word_block(&mut self, _target: &Address, _source: &[u16], _length: i64) -> Result<()> {
        Err("ST word block outside function frame".into())
    }
}

impl StMemory for Memory {
    fn copy_text(&mut self, source: &Address, target: &Address, capacity: usize) -> Result<()> {
        let source = source.shared(self)?;
        let target = target.shared(self)?;
        self.copy_text_with_limit(&source, &target, capacity)
    }
    fn skip_operation_error(&mut self, error: &str, statement: usize) -> bool {
        Memory::skip_operation_error(self, error, || format!("ST 文 {statement}: {error}"))
    }

    fn shared_memory(&mut self) -> Result<&mut Memory> {
        Ok(self)
    }

    fn load(&mut self, addr: &Address) -> Result<Scalar> {
        let arg = addr.shared(self)?;
        self.read(arg.as_ref())
    }

    fn store(&mut self, addr: &Address, value: Scalar) -> Result<()> {
        let arg = addr.shared(self)?;
        fc_trace::observe_write(
            self,
            |mem| Reading::new(0, Some(arg.code), mem.read(&arg)),
            |mem| mem.write(&arg, value),
        )
    }

    fn load_transfer(&mut self, addr: &Address) -> Result<TransferValue> {
        let arg = addr.shared(self)?;
        self.load_cell(&arg)
    }

    fn store_transfer(&mut self, addr: &Address, value: TransferValue) -> Result<()> {
        let arg = addr.shared(self)?;
        self.store_cell(&arg, value)
    }

    fn load_cell(&mut self, cell: &Arg) -> Result<TransferValue> {
        self.read_transfer(cell)
    }

    fn store_cell(&mut self, cell: &Arg, value: TransferValue) -> Result<()> {
        fc_trace::observe_write(
            self,
            |mem| Reading::new(0, Some(cell.code), mem.read(cell)),
            |mem| mem.write_transfer(cell, value),
        )
    }

    fn copy_value(&mut self, source: &Address, target: &Address) -> Result<()> {
        let source = source.shared(self)?;
        let value = self.read_transfer(source.as_ref())?;
        self.store_transfer(target, value)
    }
}

#[derive(Default)]
struct Frame<'m> {
    rows: HashMap<i64, (Code, TransferValue)>,
    text_rows: HashMap<i64, Vec<u8>>,
    wide_rows: HashMap<i64, Vec<u16>>,
    /// The elements and the members of the function's own arrays and structures, by operand. Most
    /// functions have none.
    labels: Option<Box<Memory>>,
    /// The memory of the CPU, while the body runs.
    devices: Option<&'m mut Memory>,
}

/// Whether a value may be read as another type of the same width: the reader gives it its sign.
pub(crate) fn readable(written: Code, read: Code) -> bool {
    use Code::*;
    written == read
        || matches!(
            (written, read),
            (Word | Signed16 | Unsigned16, Word | Signed16 | Unsigned16)
                | (Double | Signed32 | Unsigned32, Double | Signed32 | Unsigned32)
        )
}

impl StMemory for Frame<'_> {
    fn devices(&mut self) -> Option<&mut Memory> {
        self.devices.as_deref_mut()
    }

    fn load_wide(&mut self, row: i64) -> Result<Vec<u16>> {
        self.wide_rows.get(&row).cloned().ok_or_else(|| format!("function_local_unset: WSTRING row {row}"))
    }

    fn write_word_block(&mut self, target: &Address, source: &[u16], length: i64) -> Result<()> {
        let Address::Indexed { index, first, count, .. } = target else {
            return Err("ST BMOV requires a private WORD array".into());
        };
        let index = index.read(self)?.integer()?;
        if length < 0 || index < *first
            || index.checked_sub(*first).and_then(|offset| offset.checked_add(length))
                .is_none_or(|end| end > *count)
        {
            return Err("ST BMOV exceeds destination array".into());
        }
        for offset in 0..length {
            let word = source.get(offset as usize).copied().unwrap_or(0);
            let cell = target.element_at(index + offset)?;
            self.store_cell(&cell, TransferValue::Scalar(Scalar::Int(i64::from(word))))?;
        }
        Ok(())
    }

    fn load_text(&mut self, addr: &Address) -> Result<Vec<u8>> {
        let Address::Row(row, Code::Text) = addr else {
            return Err("ST function STRING row required".into());
        };
        self.text_rows.get(row).cloned().ok_or_else(|| {
            if *row == -1 { "function_result_unset".into() }
            else { format!("function_local_unset: row {row}") }
        })
    }

    /// What an earlier call left behind the text is not known.
    fn load_text_head(&mut self, addr: &Address) -> Result<TextHead> {
        Ok(text_head(&self.load_text(addr)?, None))
    }

    fn write_text(&mut self, addr: &Address, bytes: Vec<u8>, capacity: usize) -> Result<()> {
        let Address::Row(row, Code::Text) = addr else {
            return Err("ST function STRING row required".into());
        };
        if bytes.len() > capacity || bytes.contains(&0) {
            return Err(format!("invalid STRING value for ST row {row}"));
        }
        self.rows.remove(row);
        self.text_rows.insert(*row, bytes);
        Ok(())
    }
    fn load(&mut self, addr: &Address) -> Result<Scalar> {
        self.load_transfer(addr)?.scalar()
    }

    fn load_transfer(&mut self, addr: &Address) -> Result<TransferValue> {
        let Address::Row(row, read) = addr else {
            let cell = addr.cell(self)?;
            return self.load_cell(&cell);
        };
        let (written, value) = self.rows.get(row).ok_or_else(|| {
            if *row == -1 {
                "function_result_unset".into()
            } else {
                format!("function_local_unset: row {row}")
            }
        })?;
        if !readable(*written, *read) {
            return Err(format!(
                "type_mismatch: ST row {row} {written:?} as {read:?}"
            ));
        }
        Ok(match value {
            TransferValue::Scalar(value) => TransferValue::Scalar(read.normalize(*value)?),
            unknown => unknown.clone(),
        })
    }

    fn store(&mut self, addr: &Address, value: Scalar) -> Result<()> {
        self.store_transfer(addr, TransferValue::Scalar(value))
    }

    fn store_transfer(&mut self, addr: &Address, value: TransferValue) -> Result<()> {
        let Address::Row(row, code) = addr else {
            let cell = addr.cell(self)?;
            return self.store_cell(&cell, value);
        };
        let value = match value {
            TransferValue::Scalar(value) => TransferValue::Scalar(code.normalize(value)?),
            unknown => unknown,
        };
        fc_trace::observe_write(
            self,
            |frame| Reading::new(*row, Some(*code), frame.load(addr)),
            |frame| {
                frame.text_rows.remove(row);
                frame.rows.insert(*row, (*code, value));
                Ok(())
            },
        )
    }

    fn load_cell(&mut self, cell: &Arg) -> Result<TransferValue> {
        let Some((label, written)) = self.label(cell) else {
            return self.devices().ok_or("ST function nonlocal read")?.read_transfer(cell);
        };
        match &self.labels {
            Some(labels) if written => labels.read_transfer(cell),
            // A copy of a structure may carry this on. Any other use of the value is refused.
            _ => Ok(TransferValue::Unknown(UnwrittenValue::whole(format!(
                "function_local_unset: {label}"
            )))),
        }
    }

    fn store_cell(&mut self, cell: &Arg, value: TransferValue) -> Result<()> {
        let Some((label, written)) = self.label(cell) else {
            return fc_trace::observe_label_write(
                self.devices().ok_or("ST function nonlocal write")?,
                || cell.trace_target(),
                |memory| Reading::new(0, Some(cell.code), memory.read(cell)),
                |memory| memory.write_transfer(cell, value),
            );
        };
        if !written && cell.label_name().is_none() {
            // The other bits of the word would stay unset.
            return Err(format!("function_local_unset: {label}"));
        }
        fc_trace::observe_label_write(
            self,
            || cell.written_label(),
            |frame| {
                let before = frame.load_cell(cell).and_then(|value| value.scalar());
                Reading::new(0, Some(cell.code), before)
            },
            |frame| frame.labels.get_or_insert_default().write_transfer(cell, value),
        )
    }
}

/// An output of a function and where the call puts it.
pub(crate) struct Output {
    pub row: i64,
    pub code: Code,
    pub target: Address,
    /// The length of the STRING label that receives it.
    pub capacity: usize,
}

enum OutputValue {
    Text(Vec<u8>),
    Value(TransferValue),
}

pub(crate) struct FunctionCall {
    pub inputs: Vec<(Address, Expression)>,
    /// The inputs that are arrays or structures, with the row of each.
    pub wholes: Vec<(i64, super::whole::WholeMove)>,
    pub outputs: Vec<Output>,
    pub function: Arc<CompiledFunction>,
    pub result: Code,
    pub consumer: Code,
    pub site: String,
}

impl FunctionCall {
    pub fn read(&self, caller: &mut impl StMemory) -> Result<Scalar> {
        self.run(caller, |frame| {
            let result = self.consumer.normalize(frame.load(&Address::Row(-1, self.result))?)?;
            Ok((result, Reading::new(-1, Some(self.consumer), Ok(result))))
        })
    }

    pub fn text(&self, caller: &mut impl StMemory) -> Result<Vec<u8>> {
        self.run(caller, |frame| {
            let bytes = frame.load_text(&Address::Row(-1, self.result))?;
            Ok((bytes.clone(), Reading::text_row(-1, Ok(bytes))))
        })
    }

    fn run<T>(&self, caller: &mut impl StMemory, result: impl FnOnce(&mut Frame) -> Result<(T, Reading)>) -> Result<T> {
        let mut frame = Frame { rows: HashMap::with_capacity(self.inputs.len() + 1), ..Frame::default() };
        for (_, whole) in &self.wholes {
            fc_trace::with_call(None, || whole.pass(caller, &mut frame))?;
        }
        for (target, source) in &self.inputs {
            if let Address::WideRow(row) = target {
                frame.wide_rows.insert(*row, source.wide(caller)?);
            } else if matches!(target, Address::Row(_, Code::Text)) {
                let bytes = source.text(caller)?;
                let Address::Row(row, _) = target else { unreachable!() };
                match self.function.string_limits.get(row) {
                    Some(capacity) => frame.write_text(target, bytes, *capacity)?,
                    // The reader records capacities only for rows the body
                    // references. An input the body never touches has no
                    // capacity and can never be read, so the argument is
                    // evaluated (errors still surface) and then dropped.
                    None if !self.function.rows.contains(row) => {}
                    None => return Err("ST function STRING input capacity missing".into()),
                }
            } else {
                let value = source.read(caller)?;
                fc_trace::with_call(None, || frame.store(target, value))?;
            }
        }
        let trace = fc_trace::begin(&self.function.pou, &self.site);
        if let Some(index) = trace {
            fc_trace::inputs(
                index,
                frame
                    .snapshot(self.inputs.iter().filter_map(|(target, _)| match target {
                        Address::Row(row, _) => Some(*row),
                        _ => None,
                    }).chain(self.wholes.iter().map(|(row, _)| *row)), &self.function.whole_rows)
                    .0,
            );
        }
        frame.devices = caller.devices();
        self.function
            .program
            .run_traced(&mut frame, &mut [], trace)?;
        let (result, reading) = result(&mut frame)?;
        let outputs = self.outputs.iter().map(|output| frame.output(output)).collect::<Result<Vec<_>>>()?;
        if let Some(index) = trace {
            let (values, omitted) = frame.snapshot(self.function.rows.iter().copied(), &self.function.whole_rows);
            fc_trace::finish(
                index,
                values,
                Some(reading),
                omitted,
            );
        }
        for (output, value) in self.outputs.iter().zip(outputs) {
            match value {
                OutputValue::Text(bytes) => caller.write_text(&output.target, bytes, output.capacity)?,
                OutputValue::Value(value) => caller.store_transfer(&output.target, value)?,
            }
        }
        Ok(result)
    }
}

impl Frame<'_> {
    /// The value of an output for the caller. GX Works3 leaves what an earlier call put there when this one has not
    /// written it, which the trial does not follow: the caller gets a value it cannot use.
    fn output(&mut self, output: &Output) -> Result<OutputValue> {
        let row = output.row;
        if output.code == Code::Text {
            return Ok(OutputValue::Text(self.load_text(&Address::Row(row, Code::Text))?));
        }
        Ok(OutputValue::Value(if self.rows.contains_key(&row) {
            self.load_transfer(&Address::Row(row, output.code))?
        } else {
            TransferValue::Unknown(UnwrittenValue::whole(format!("function_output_unset: row {row}")))
        }))
    }

    /// The label a cell or a bit of it is stored under, and whether it has been written.
    fn label<'c>(&self, cell: &'c Arg) -> Option<(&'c str, bool)> {
        let label = cell.stored_label()?;
        let written = self.labels.as_ref().is_some_and(|labels| labels.has_label(label));
        Some((label, written))
    }

    fn snapshot(
        &self,
        rows: impl Iterator<Item = i64>,
        wholes: &std::collections::BTreeSet<i64>,
    ) -> (Vec<Reading>, usize) {
        let mut omitted = 0;
        let mut readings = Vec::new();
        for row in rows {
            if readings.len() == fc_trace::MAX_ROWS {
                omitted += 1;
                continue;
            }
            if wholes.contains(&row) {
                // The monitor shows one value for each row. The writes to the elements are listed.
                readings.push(Reading::new(row, None, Err("array_or_structure_not_shown".into())));
                continue;
            }
            if let Some(bytes) = self.text_rows.get(&row) {
                readings.push(Reading::text_row(row, Ok(bytes.clone())));
                continue;
            }
            let (code, value) = self.rows.get(&row).map_or(
                (None, Err("function_local_unset".into())),
                |(code, value)| (Some(*code), value.scalar()),
            );
            readings.push(Reading::new(row, code, value));
        }
        (readings, omitted)
    }
}

pub(crate) struct CompiledFunction {
    pou: String,
    table: String,
    program: StProgram,
    rows: std::collections::BTreeSet<i64>,
    /// The rows that are arrays or structures.
    whole_rows: std::collections::BTreeSet<i64>,
    string_limits: HashMap<i64, usize>,
    /// Whether the body, or a function it calls, uses devices of the CPU.
    pub(super) uses_devices: bool,
}

#[derive(Default)]
pub(super) struct Functions<'a> {
    pub(super) section: Option<&'a gx3sim_ir::fbd::FbdSection>,
    /// Compiles the FB bodies in LD, where the caller has the rows of the document.
    pub(super) ladder: Option<crate::fb::Ladder<'a>>,
    context: Option<&'a StContext>,
    pub(super) compiled: HashMap<String, (String, Arc<crate::fb::FunctionBody>)>,
    // The same body can be reached at different depths. Keep its validated
    // remaining depth budget with the cached program.
    cache: RefCell<HashMap<(String, usize), Arc<CompiledFunction>>>,
}

impl<'a> Functions<'a> {
    pub fn new(context: Option<&'a StContext>) -> Self {
        Self {
            context,
            ..Self::default()
        }
    }

    pub fn resolve(
        &self,
        pou: &str,
        table: &str,
        labels: &LabelShapes,
        stack: &[String],
    ) -> Result<Arc<CompiledFunction>> {
        if stack.iter().any(|parent| parent == pou) {
            return Err(format!("recursive_call: {pou}"));
        }
        if stack.len() >= MAX_CALL_DEPTH {
            return Err(format!("call_depth: {MAX_CALL_DEPTH}"));
        }
        let key = (pou.to_owned(), stack.len());
        if let Some(function) = self.cache.borrow().get(&key) {
            if function.table != table {
                return Err(format!("ST function table_mismatch: {pou}"));
            }
            return Ok(function.clone());
        }
        let body = self
            .context
            .ok_or("ST function context unavailable")?
            .expression_function(pou)?;
        if body.table != table {
            return Err(format!("ST function table_mismatch: {pou}"));
        }
        let mut nested = stack.to_vec();
        nested.push(pou.to_owned());
        let mut compiler = Compiler::new(&body, labels, self, &nested)?;
        let uses_devices = !body.devices.is_empty() || compiler.calls_with_devices()?;
        let program = compiler.compile_body(&body)?;
        let rows = body
            .labels
            .iter()
            .filter_map(|(_, _, label)| label.rsplit_once('/')?.1.parse().ok())
            .collect();
        let whole_rows = body
            .labels
            .iter()
            .filter(|(_, _, label)| {
                labels.declarations.get(label).is_some_and(|(kind, dims)| *kind == Some(99) || !dims.is_empty())
            })
            .filter_map(|(_, _, label)| label.rsplit_once('/')?.1.parse().ok())
            .collect();
        let function = Arc::new(CompiledFunction {
            whole_rows,
            uses_devices,
            pou: pou.into(),
            program,
            table: body.table,
            rows,
            string_limits: body.string_limits.iter().filter_map(|(key, size)| {
                Some((key.rsplit_once('/')?.1.parse().ok()?, *size))
            }).collect(),
        });
        self.cache.borrow_mut().insert(key, function.clone());
        Ok(function)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::st::Statement;
    use std::collections::BTreeMap;

    #[test]
    fn string_function_reads_and_returns_private_rows() {
        let input = Arg::parse("_lid/22/1", "Ass", true).unwrap();
        let call = FunctionCall {
            inputs: vec![(Address::Row(1, Code::Text), Expression::Address(Address::Shared(input.clone())))],
            wholes: vec![],
            outputs: vec![],
            function: Arc::new(CompiledFunction {
                pou: "22".into(),
                table: "10".into(),
                rows: [-1, 1].into(),
                whole_rows: Default::default(),
                uses_devices: false,
                string_limits: [(1, 32)].into(),
                program: StProgram {
                    positions: vec![],
                    block_span: None,
                    source: None,
                    statements: vec![Statement::TextMove(
                        Address::Row(-1, Code::Text),
                        Expression::Address(Address::Row(1, Code::Text)),
                        32,
                    )],
                },
            }),
            result: Code::Text,
            consumer: Code::Text,
            site: "ST".into(),
        };
        let mut memory = Memory::default();
        for value in [b"-123".as_slice(), b"12.375".as_slice()] {
            memory.write_text_with_limit(&input, value.to_vec(), 32).unwrap();
            assert_eq!(call.text(&mut memory).unwrap(), value);
        }
        let result = Arg::parse("_lid/10/-1", "Ass", false).unwrap();
        assert!(memory.read_text(&result).unwrap().is_empty());
    }

    #[test]
    fn unused_string_input_without_capacity_is_accepted() {
        let input = Arg::parse("_lid/22/1", "Ass", true).unwrap();
        let mut memory = Memory::default();
        memory.write_text_with_limit(&input, b"abc".to_vec(), 32).unwrap();
        let call = FunctionCall {
            inputs: vec![(Address::Row(2, Code::Text), Expression::Address(Address::Shared(input.clone())))],
            wholes: vec![],
            outputs: vec![],
            function: Arc::new(CompiledFunction {
                pou: "22".into(),
                table: "10".into(),
                rows: [-1].into(),
                whole_rows: Default::default(),
                uses_devices: false,
                string_limits: HashMap::new(),
                program: StProgram {
                    positions: vec![],
                    block_span: None,
                    source: None,
                    statements: vec![Statement::Move(
                        Address::Row(-1, Code::Word),
                        Expression::Literal(Scalar::Int(7)),
                    )],
                },
            }),
            result: Code::Word,
            consumer: Code::Signed16,
            site: "ST".into(),
        };
        assert_eq!(call.read(&mut memory).unwrap(), Scalar::Int(7));
        // A referenced STRING row with no capacity is still rejected.
        let mut used = call;
        used.function = Arc::new(CompiledFunction {
            pou: "22".into(),
            table: "10".into(),
            rows: [-1, 2].into(),
            whole_rows: Default::default(),
            uses_devices: false,
            string_limits: HashMap::new(),
            program: StProgram::default(),
        });
        assert!(used.read(&mut memory).unwrap_err().contains("capacity missing"));
    }

    #[test]
    fn conditional_function_results_are_private_to_each_invocation() {
        let cond = Arg::parse("M0", "Abl", true).unwrap();
        let output = Arg::parse("_lid/10/-1", "A16", true).unwrap();
        let mut mem = Memory::default();
        mem.write(&cond, Scalar::Bool(true)).unwrap();
        mem.write(&output, Scalar::Int(41)).unwrap();
        let call = FunctionCall {
            inputs: vec![(
                Address::Row(1, Code::Bool),
                Expression::Address(Address::Shared(cond.clone())),
            )],
            wholes: vec![],
            outputs: vec![],
            function: Arc::new(CompiledFunction {
                pou: "123".into(),
                table: "10".into(),
                rows: [-1, 1].into(),
                whole_rows: Default::default(),
                uses_devices: false,
                string_limits: HashMap::new(),
                program: StProgram {
                    positions: Vec::new(),
                    block_span: None,
                    source: None,
                    statements: vec![Statement::If {
                        branches: vec![(
                            Expression::Address(Address::Row(1, Code::Bool)),
                            StProgram {
                                positions: Vec::new(),
                                block_span: None,
                                source: None,
                                statements: vec![Statement::Move(
                                    Address::Row(-1, Code::Word),
                                    Expression::Literal(Scalar::Int(65535)),
                                )],
                            },
                        )],
                        otherwise: StProgram::default(),
                    }],
                },
            }),
            result: Code::Word,
            consumer: Code::Signed16,
            site: "ST".into(),
        };
        let ((), trace) = fc_trace::capture("123", || {
            assert_eq!(call.read(&mut mem).unwrap(), Scalar::Int(-1));
            assert_eq!(call.read(&mut mem).unwrap(), Scalar::Int(-1));
        });
        let trace = serde_json::to_value(trace).unwrap();
        let calls = trace["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0]["inputs"][0]["value"], true);
        assert_eq!(calls[0]["exit"][0]["value"], 65535);
        assert_eq!(calls[1]["caller_result"]["value"], -1);
        let (_, next) = fc_trace::capture("123", || {});
        assert!(next.calls.is_empty());
        assert_eq!(mem.read(&output).unwrap(), Scalar::Int(41));
        mem.write(&cond, Scalar::Bool(false)).unwrap();
        assert_eq!(call.read(&mut mem).unwrap_err(), "function_result_unset");

        let mut frame = Frame::default();
        assert!(frame
            .load(&Address::Row(2, Code::Real32))
            .unwrap_err()
            .contains("function_local_unset"));
        frame
            .store(&Address::Row(2, Code::Double), Scalar::Int(1))
            .unwrap();
        assert!(frame
            .load(&Address::Row(2, Code::Real32))
            .unwrap_err()
            .contains("type_mismatch"));
    }

    #[test]
    fn private_word_block_preserves_utf16_and_checks_bounds() {
        let mut frame = Frame::default();
        let element = |index| Address::Indexed {
            base: "_lid/10/2".into(),
            code: "A16",
            first: 0,
            count: 3,
            index: Box::new(Expression::Literal(Scalar::Int(index))),
        };
        let source: Vec<_> = "温度".encode_utf16().collect();
        frame.write_word_block(&element(0), &source, 3).unwrap();
        assert_eq!(frame.load(&element(0)).unwrap(), Scalar::Int(0x6e29));
        assert_eq!(frame.load(&element(1)).unwrap(), Scalar::Int(0x5ea6));
        assert_eq!(frame.load(&element(2)).unwrap(), Scalar::Int(0));
        assert!(frame.write_word_block(&element(1), &source, 3).is_err());
        assert_eq!(frame.load(&element(1)).unwrap(), Scalar::Int(0x5ea6));
    }

    #[test]
    fn unset_members_stay_unset_when_a_structure_is_copied() {
        let mut frame = Frame::default();
        let cell = |row, member, code| {
            Arg::parse(&format!("I{{b=l{{id=_lid/10/{row}}}:m=pl{{id=_lid/20/{member}}}}}"), code, false).unwrap()
        };
        let bit = "M{b=I{b=l{id=_lid/10/1}:m=pl{id=_lid/20/2}}:m=c{s=Dots:v=3}}";
        let bit = Address::Shared(Arg::parse(bit, "Abl", false).unwrap());
        frame.store(&Address::Shared(cell(1, 1, "A16")), Scalar::Int(7)).unwrap();
        // The other bits of the word are unknown.
        assert!(frame.store(&bit, Scalar::Bool(true)).unwrap_err().contains("function_local_unset"));
        for member in [1, 2] {
            let value = frame.load_cell(&cell(1, member, "A16")).unwrap();
            frame.store_cell(&cell(2, member, "A16"), value).unwrap();
        }
        let mut read = |member| frame.load(&Address::Shared(cell(2, member, "A16")));
        assert_eq!(read(1).unwrap(), Scalar::Int(7));
        assert!(read(2).unwrap_err().contains("function_local_unset"));
        frame.store(&Address::Shared(cell(1, 2, "A16")), Scalar::Int(1)).unwrap();
        frame.store(&bit, Scalar::Bool(true)).unwrap();
        assert_eq!(frame.load(&Address::Shared(cell(1, 2, "A16"))).unwrap(), Scalar::Int(9));
        let device = Address::Shared(Arg::parse("D0", "A16", true).unwrap());
        assert!(frame.load(&device).unwrap_err().contains("nonlocal"));
        assert!(frame.store(&device, Scalar::Int(1)).unwrap_err().contains("nonlocal"));
    }

    #[test]
    fn a_function_uses_devices_and_stores_its_outputs_after_it_has_run() {
        let device = |name: &str| Address::Shared(Arg::parse(name, "A16", true).unwrap());
        let output = |row, name: &str| Output { row, code: Code::Word, target: device(name), capacity: 0 };
        let call = FunctionCall {
            inputs: vec![(Address::Row(1, Code::Word), Expression::Address(device("D1")))],
            wholes: vec![],
            // Row 3 is never written.
            outputs: vec![output(2, "D1"), output(3, "D2")],
            function: Arc::new(CompiledFunction {
                pou: "22".into(),
                table: "10".into(),
                rows: [-1, 1, 2, 3].into(),
                whole_rows: Default::default(),
                uses_devices: true,
                string_limits: HashMap::new(),
                program: StProgram {
                    positions: vec![],
                    block_span: None,
                    source: None,
                    statements: vec![
                        Statement::Move(device("D0"), Expression::Address(Address::Row(1, Code::Word))),
                        Statement::Move(Address::Row(2, Code::Word), Expression::Literal(Scalar::Int(9))),
                        // The caller's operand still has its value here.
                        Statement::Move(Address::Row(-1, Code::Word), Expression::Address(device("D1"))),
                    ],
                },
            }),
            result: Code::Word,
            consumer: Code::Word,
            site: "ST".into(),
        };
        let mut memory = Memory::default();
        for (name, value) in [("D1", 5), ("D2", 7)] {
            memory.store(&device(name), Scalar::Int(value)).unwrap();
        }
        assert_eq!(call.read(&mut memory).unwrap(), Scalar::Int(5));
        assert_eq!(memory.load(&device("D0")).unwrap(), Scalar::Int(5));
        assert_eq!(memory.load(&device("D1")).unwrap(), Scalar::Int(9));
        assert!(memory.load(&device("D2")).unwrap_err().contains("function_output_unset"));
    }

    #[test]
    fn trace_keeps_two_invocations_and_their_locals_separate() {
        let input = Arg::parse("D0", "A16s", true).unwrap();
        let selected = Arg::parse("M0", "Abl", true).unwrap();
        let mut memory = Memory::default();
        let assign = |span| StProgram {
            positions: vec![span],
            block_span: Some(span),
            source: None,
            statements: vec![Statement::Move(
                Address::Row(2, Code::Signed16),
                Expression::Address(Address::Row(1, Code::Signed16)),
            )],
        };
        let call = FunctionCall {
            inputs: vec![
                (
                    Address::Row(1, Code::Signed16),
                    Expression::Address(Address::Shared(input.clone())),
                ),
                (
                    Address::Row(4, Code::Bool),
                    Expression::Address(Address::Shared(selected.clone())),
                ),
            ],
            wholes: vec![],
            outputs: vec![],
            function: Arc::new(CompiledFunction {
                pou: "20".into(),
                table: "10".into(),
                rows: [-1, 1, 2, 3, 4].into(),
                whole_rows: Default::default(),
                uses_devices: false,
                string_limits: HashMap::new(),
                program: StProgram {
                    positions: vec![(0, 11), (12, 90), (91, 108)],
                    block_span: None,
                    source: None,
                    statements: vec![
                        Statement::Move(
                            Address::Row(2, Code::Signed16),
                            Expression::Literal(Scalar::Int(99)),
                        ),
                        Statement::If {
                            branches: vec![(
                                Expression::Address(Address::Row(4, Code::Bool)),
                                assign((23, 36)),
                            )],
                            otherwise: assign((50, 64)),
                        },
                        Statement::Move(
                            Address::Row(-1, Code::Signed16),
                            Expression::Address(Address::Row(2, Code::Signed16)),
                        ),
                    ],
                },
            }),
            result: Code::Signed16,
            consumer: Code::Signed16,
            site: "ST".into(),
        };
        let ((), trace) = fc_trace::capture("20", || {
            for input_value in [7, -12] {
                memory.write(&input, Scalar::Int(input_value)).unwrap();
                memory
                    .write(&selected, Scalar::Bool(input_value > 0))
                    .unwrap();
                assert_eq!(call.read(&mut memory).unwrap(), Scalar::Int(input_value));
            }
        });
        let trace = serde_json::to_value(trace).unwrap();
        for (ordinal, input_value) in [7, -12].into_iter().enumerate() {
            let call = &trace["calls"][ordinal];
            assert_eq!(call["inputs"][0]["value"], input_value);
            assert_eq!(call["exit"][0]["value"], input_value);
            assert_eq!(call["exit"][2]["value"], input_value);
            assert_eq!(call["exit"][3]["reason"], "function_local_unset");
            let events = call["events"].as_array().unwrap();
            assert_eq!(events[0]["before"]["reason"], "function_local_unset: row 2");
            assert_eq!(events[0]["after"]["value"], 99);
            assert_eq!(
                events[1]["outcome"],
                if ordinal == 0 { "taken" } else { "false" }
            );
            if ordinal == 1 {
                assert_eq!(events[2]["outcome"], "else");
            }
            let write = &events[2 + ordinal];
            assert_eq!(write["kind"], "write");
            assert_eq!(
                write["source"],
                if ordinal == 0 {
                    serde_json::json!([23, 36])
                } else {
                    serde_json::json!([50, 64])
                }
            );
            assert_eq!(write["before"]["value"], 99);
            assert_eq!(write["after"]["value"], input_value);
        }
        let ((), trace) = fc_trace::capture("99", || {
            assert_eq!(call.read(&mut memory).unwrap(), Scalar::Int(-12));
        });
        assert!(trace.calls.is_empty());
    }

    #[test]
    fn plain_st_move_carries_an_unwritten_function_output() {
        let layout = Arc::new(crate::fc_memory::Layout::new("10", &[]));
        let source = Arg::parse("_lid/10/2", "Abl", false).unwrap();
        let output = Arg::parse("_lid/20/1", "Abl", true).unwrap();
        let program = StProgram {
            positions: Vec::new(),
            block_span: None,
            source: None,
            statements: vec![Statement::Move(
                Address::Shared(output.clone()),
                Expression::Address(Address::Shared(source)),
            )],
        };
        let mut mem = Memory::default();
        mem.with_function_scope(|mem| {
            mem.call_function(&layout, |_| Ok(()))?;
            program.run(mem, &mut [])
        })
        .unwrap();
        assert_eq!(
            mem.read(&output).unwrap_err(),
            "indeterminate_value_used: _lid/10/2"
        );
    }

    #[test]
    fn recursion_and_depth_stop_before_resolving_a_body() {
        let labels = LabelShapes {
            declarations: BTreeMap::new(),
            fb_tables: vec![],
            member_locations: vec![],
            member_at: vec![],
        };
        let functions = Functions::default();
        assert!(
            matches!(functions.resolve("1", "10", &labels, &["1".into()]), Err(e) if e == "recursive_call: 1")
        );
        assert!(
            matches!(functions.resolve("1", "10", &labels, &vec!["2".into(); MAX_CALL_DEPTH]), Err(e) if e == "call_depth: 32")
        );
    }
}

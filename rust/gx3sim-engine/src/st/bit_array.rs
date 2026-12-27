//! Direct MIL-bound bit-array calls and their scalar MOV or counted BLKMOV.
use super::*;
use crate::memory::{TransferValue, UnwrittenValue};
use gx3sim_ir::st::ActualSource;

enum Port {
    Bits(Vec<Address>),
    Scalar(Address),
}
pub(super) struct Call {
    name: String,
    count: usize,
    enable: Option<(Address, Address)>,
    source: Port,
    target: Port,
    boolean: bool,
}

impl Call {
    pub(super) fn compile(
        scope: &Compiler<'_>,
        assign: &StAssignmentBinding,
        node: &StNode,
        target: &StNode,
        rhs: &StNode,
        call: &StCallBinding,
    ) -> Result<Self> {
        let [callee, args @ ..] = rhs.children.as_slice() else {
            return Err("invalid ST bit array call".into());
        };
        let ([(read, temp)], [result_type], [(used, op, start, end)]) = (
            call.result_reads.as_slice(),
            call.result_types.as_slice(),
            call.result_uses.as_slice(),
        ) else {
            return Err("invalid ST bit array result".into());
        };
        if assign.status != "transfer"
            || rhs.kind != "call"
            || callee.kind != "name"
            || !callee.value.eq_ignore_ascii_case(&call.callee)
            || !callee.children.is_empty()
            || call.callee_origin != "external"
            || call.status != "bound"
            || !call.eno_reads.is_empty()
            || !call.eno_types.is_empty()
            || (
                assign.position,
                assign.operation.as_str(),
                node.start,
                node.end,
            ) != (*used, op.as_str(), *start, *end)
            || !(call.frame_start > 0
                && call.frame_start < call.funcall_position
                && call.funcall_position < *read
                && *read < call.frame_end
                && call.frame_end + 1 == *used)
            || !temp.starts_with("tl{")
            || args.len() != call.arguments.len()
            || args.len() != call.formal_rows.len()
        {
            return Err("invalid ST bit array result binding".into());
        }
        let name = call.callee.to_ascii_uppercase();
        let base = name.strip_suffix("_E").unwrap_or(&name);
        let (src, dest, formal) = signature(&name).ok_or("unsupported ST bit array call")?;
        let boolean = base == "GET_BOOL_ADDR";
        let offset = if name == base { 0 } else { 2 };
        if result_type != &[dest, dest]
            || args.len() != offset + if boolean { 1 } else { 2 }
            || !(if dest == "Aba" {
                assign.operation == "BLKMOV" && assign.operand_types == ["Abl", "Abl", "A16"]
            } else {
                assign.operation == "MOV" && assign.operand_types == [dest, dest]
            })
        {
            return Err("invalid ST bit array signature".into());
        }
        let mut previous = call.frame_start;
        for (i, (arg, syntax)) in call.arguments.iter().zip(args).enumerate() {
            let (row, port, ty) = if offset == 2 && i == 0 {
                (-2, "EN", "Abl")
            } else if offset == 2 && i == 1 {
                (-3, "ENO", "Abl")
            } else if i == offset {
                (1, formal, src)
            } else {
                (2, "n", "A16")
            };
            let output = row == -3;
            if arg.index != i as i64
                || call.formal_rows[i] != row
                || arg.formal_row != row
                || arg.formal_name != port
                || arg.kind != "argument"
                || syntax.kind != arg.kind
                || !arg.formal_name_written.is_empty()
                || syntax.children.len() != 1
                || (syntax.start, syntax.end) != (arg.start, arg.end)
                || arg.direction != if output { "output" } else { "input" }
                || arg.formal_class != if row < 0 { "" } else { "VAR_INPUT" }
                || arg.move_types != [ty, ty]
                || !matches!(arg.actual_source, ActualSource::Empty(_))
                || !(if output {
                    call.funcall_position < arg.move_position && arg.move_position < *read
                } else {
                    previous < arg.move_position && arg.move_position < call.funcall_position
                })
            {
                return Err("invalid ST bit array actual binding".into());
            }
            if !output {
                previous = arg.move_position;
            }
        }
        let actual = |i: usize| &args[i].children[0];
        let addr = |i: usize, ty, output| {
            scope
                .address(
                    actual(i),
                    ty,
                    output,
                    Some(&call.arguments[i].actual_operand),
                )
                .map(|a| a.0)
        };
        let count = if boolean {
            1
        } else {
            let literal = actual(offset + 1);
            let n = literal
                .value
                .parse::<usize>()
                .map_err(|_| "invalid ST bit count")?;
            let max = if matches!(base, "BITARR_TO_INT" | "INT_TO_BITARR") {
                16
            } else {
                32
            };
            if literal.kind != "number"
                || !literal.children.is_empty()
                || n < 4
                || n > max
                || n % 4 != 0
                || call.arguments[offset + 1].actual_operand != format!("c{{s=K_1:v={n}:si=s}}")
            {
                return Err(format!("bit_count_range: {n}"));
            }
            n
        };
        let enable = (offset == 2)
            .then(|| -> Result<_> { Ok((addr(0, "Abl", false)?, addr(1, "Abl", true)?)) })
            .transpose()?;
        let source = if matches!(src, "Abl" | "Aba") {
            Port::Bits(slice(
                scope,
                actual(offset),
                count,
                boolean,
                Some(&call.arguments[offset].actual_operand),
            )?)
        } else {
            Port::Scalar(addr(offset, src, false)?)
        };
        let target = if dest == "Aba" {
            Port::Bits(slice(scope, target, count, false, None)?)
        } else {
            Port::Scalar(scope.address(target, dest, true, None)?.0)
        };
        Ok(Self {
            name,
            count,
            enable,
            source,
            target,
            boolean,
        })
    }

    pub(super) fn run(&self, mem: &mut impl StMemory) -> Result<()> {
        if let Some((en, eno)) = &self.enable {
            if !mem.load(en)?.bit()? {
                mem.store(eno, Scalar::Bool(false))?;
                if let Port::Scalar(target) = &self.target {
                    mem.store_transfer(
                        target,
                        TransferValue::Unknown(UnwrittenValue::whole(format!(
                            "{} EN is FALSE",
                            self.name
                        ))),
                    )?;
                }
                return Ok(());
            }
        }
        let bits: Vec<TransferValue> = match &self.source {
            Port::Bits(addrs) => addrs
                .iter()
                .map(|a| mem.load_transfer(a))
                .collect::<Result<_>>()?,
            Port::Scalar(a) => {
                let word = mem.load(a)?.integer()?;
                (0..self.count)
                    .map(|i| TransferValue::Scalar(Scalar::Bool(word & (1 << i) != 0)))
                    .collect()
            }
        };
        let packed = if matches!(self.target, Port::Scalar(_)) {
            let mut word = 0i64;
            for (i, value) in bits.iter().enumerate() {
                word |= i64::from(value.scalar()?.bit()?) << i;
            }
            Some(if self.boolean {
                Scalar::Bool(word != 0)
            } else {
                Scalar::Int(word)
            })
        } else {
            None
        };
        if let Some((_, eno)) = &self.enable {
            mem.store(eno, Scalar::Bool(true))?;
        }
        match (&self.target, packed) {
            (Port::Scalar(to), Some(value)) => mem.store(to, value),
            (Port::Bits(to), None) => {
                for (address, value) in to.iter().zip(bits) {
                    mem.store_transfer(address, value)?;
                }
                Ok(())
            }
            _ => unreachable!(),
        }
    }
}

fn slice(
    scope: &Compiler<'_>,
    node: &StNode,
    count: usize,
    whole: bool,
    expected: Option<&str>,
) -> Result<Vec<Address>> {
    let (base, index) = match (whole, node.kind.as_str(), node.children.as_slice()) {
        (true, "name", []) => (node, None),
        (false, "index", [base, index])
            if base.kind == "name" && index.kind == "number" && index.children.is_empty() =>
        {
            (base, Some(index))
        }
        _ => return Err("array_shape_unmodelled: BOOL slice".into()),
    };
    let (key, "label") = scope.name_binding(base)? else {
        return Err("BOOL array label required".into());
    };
    let Some((Some(1), dims)) = scope.arrays.get(key) else {
        return Err("BOOL array declaration required".into());
    };
    if scope.labels.declarations.get(key) != scope.arrays.get(key) {
        return Err("BOOL array shape differs".into());
    }
    let [(first, length)] = dims.as_slice() else {
        return Err("one dimensional BOOL array required".into());
    };
    let start = if let Some(n) = index {
        n.value
            .parse::<i64>()
            .map_err(|_| "invalid BOOL array index")?
    } else {
        *first
    };
    let last = start
        .checked_add(count as i64)
        .ok_or("index_out_of_range")?;
    if start < *first || last > first.checked_add(*length).ok_or("index_out_of_range")? {
        return Err(format!("index_out_of_range: {key}[{start}]"));
    }
    if let Some(raw) = expected {
        let matches = if whole {
            raw == key
        } else {
            crate::memory::is_saved_element(raw, key, start)
        };
        if !matches {
            return Err("ST bit array source differs from MIL".into());
        }
    }
    let key = scope.bound_label(key)?;
    (start..last)
        .map(|i| {
            let i = i32::try_from(i).map_err(|_| "BOOL array index out of range")?;
            Ok(Address::Shared(Arg::parse(
                &element_key(&key, i),
                "Abl",
                false,
            )?))
        })
        .collect()
}

/// The input type, the result type and the input name of a bit array function.
pub(crate) fn signature(name: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match name.strip_suffix("_E").unwrap_or(name) {
        "INT_TO_BITARR" => ("A16", "Aba", "s"),
        "DINT_TO_BITARR" => ("A32", "Aba", "s"),
        "BITARR_TO_INT" => ("Abl", "A16", "BitArr"),
        "BITARR_TO_DINT" => ("Abl", "A32", "BitArr"),
        "CPY_BITARR" => ("Abl", "Aba", "BitArrIn"),
        "GET_BOOL_ADDR" if name == "GET_BOOL_ADDR" => ("Aba", "Abl", "s"),
        _ => return None,
    })
}

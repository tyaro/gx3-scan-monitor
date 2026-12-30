//! Prepared FB bodies and their instance-specific execution state.
use crate::fbd::{CompileContext, FbdRow, UserFunction, MAX_CALL_DEPTH};
use crate::fc_memory::Layout as FunctionLayout;
use crate::ld::{resolve_targets, BodyLoop, Row, RowFlow, RowState, Step, WiredOutputs};
use crate::library_fb::Prepared as LibraryFb;
use crate::memory::{Arg, Memory};
use crate::st::StProgram;
use gx3sim_ir::fbd::{FbCall, FbdSheet, MilEntry};
use gx3sim_ir::{Instruction, Key, LdCall, TrialIr};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

type Result<T> = std::result::Result<T, String>;

pub(crate) struct LdFb {
    rows: Vec<Row>,
    depth: usize,
}

pub(crate) struct LdFunction {
    layout: Arc<FunctionLayout>,
    rows: Vec<Row>,
    trace: crate::fc_trace::SharedSite,
}

impl LdFunction {
    #[cfg(test)]
    pub fn run(&self, memory: &mut Memory) -> Result<()> {
        self.run_at(memory, "ST · FC呼出し")
    }

    pub fn run_at(&self, memory: &mut Memory, site: &str) -> Result<()> {
        memory.call_function(&self.layout, |memory| {
            self.trace.run_at(memory, site, |memory, trace| {
                crate::fc_trace::with_call(trace, || {
                    for row in &self.rows {
                        if !matches!(
                            row.resume(memory, &mut [], &mut RowState::function(trace.is_some()))?,
                            RowFlow::Next
                        ) {
                            return Err("unsupported control flow inside LD function".into());
                        }
                    }
                    Ok(())
                })
            })
        })
    }
}

pub(crate) enum FunctionBody {
    Fbd(UserFunction),
    Ld(Arc<LdFunction>),
}

impl FunctionBody {
    fn depth(&self) -> usize {
        match self {
            Self::Fbd(body) => body.depth(),
            Self::Ld(_) => 1,
        }
    }

    pub fn run(&self, memory: &mut Memory, edges: &mut [bool]) -> Result<()> {
        self.run_at(memory, edges, "ST · FC呼出し")
    }

    pub fn run_at(&self, memory: &mut Memory, edges: &mut [bool], site: &str) -> Result<()> {
        match self {
            Self::Fbd(body) => body.run(memory, edges, site),
            Self::Ld(body) => body.run_at(memory, site),
        }
    }
}

pub(crate) enum Body {
    Ld(Arc<LdFb>),
    Fbd(Arc<[FbdRow]>),
    St(Arc<StProgram>),
    Library(Box<LibraryFb>),
}

impl Body {
    pub fn run_from_fbd(
        &self,
        memory: &mut Memory,
        edges: &mut [bool],
        key: &str,
        position: usize,
        site: Option<&crate::fc_trace::SharedSite>,
    ) -> Result<()> {
        if !crate::fc_trace::tracing() || matches!(self, Self::Library(_)) {
            return self.run(memory, edges);
        }
        let label = format!("FBD · MIL {position}");
        let mut execute = |memory: &mut Memory, index| match self {
            Self::St(body) => body.run_traced(memory, edges, index),
            _ => crate::fc_trace::with_call(index, || match self {
                Self::Ld(body) => body.run_with_trace(memory, edges, index.is_some()),
                Self::Fbd(rows) => FbdRow::run_body_traced(rows, memory, edges, index.is_some()),
                _ => unreachable!(),
            }),
        };
        if let Some(site) = site {
            site.run_at(memory, &label, execute)
        } else {
            execute(memory, crate::fc_trace::begin(key, &label))
        }
    }

    pub fn depth(&self) -> usize {
        match self {
            Self::Ld(body) => body.depth,
            Self::Fbd(rows) => FbdRow::body_depth(rows),
            Self::St(_) | Self::Library(_) => 0,
        }
    }

    pub fn run(&self, memory: &mut Memory, edges: &mut [bool]) -> Result<()> {
        crate::fc_trace::with_call(None, || match self {
            Self::Ld(body) => body.run(memory, edges),
            Self::Fbd(rows) => FbdRow::run_body(rows, memory, edges),
            Self::St(body) => body.run(memory, edges),
            Self::Library(body) => body.run(memory),
        })
    }
}

impl LdFb {
    pub fn run(&self, memory: &mut Memory, edges: &mut [bool]) -> Result<()> {
        self.run_with_trace(memory, edges, false)
    }

    fn run_with_trace(&self, memory: &mut Memory, edges: &mut [bool], trace: bool) -> Result<()> {
        let frame = std::mem::take(&mut memory.frame);
        let result = self.execute(memory, edges, trace);
        memory.frame = frame;
        result
    }

    fn execute(&self, memory: &mut Memory, edges: &mut [bool], trace: bool) -> Result<()> {
        let mut index = 0;
        let mut state = RowState::function(trace);
        let mut loops = BodyLoop::default();
        let mut finished_rows = 0;
        while finished_rows < 100_000 {
            let Some(row) = self.rows.get(index) else {
                return loops.finish();
            };
            let flow = row.resume(memory, edges, &mut state)?;
            if let Some(next) = loops.next(&flow, index, self.rows.len(), memory, false)? {
                index = next;
            } else if matches!(flow, RowFlow::End) {
                return Ok(());
            } else {
                return Err("unsupported control flow inside LD FB body".into());
            }
            state.advance();
            // The loops have a limit of their own.
            if !loops.is_open() {
                finished_rows += 1;
            }
        }
        if index == self.rows.len() {
            loops.finish()
        } else {
            Err("jump_loop_limit: 100000".into())
        }
    }
}

/// Bodies by instance. The compilers of one document share them, so that every call of an instance has the same edges.
type Shared<T> = Rc<RefCell<HashMap<String, Arc<T>>>>;

/// What a call from ST needs to compile a body in LD.
#[derive(Clone)]
pub(crate) struct Ladder<'a> {
    doc: &'a TrialIr,
    rows: &'a BTreeMap<&'a Key, &'a gx3sim_ir::Row>,
    instances: Shared<LdFb>,
    fbd_instances: Shared<[FbdRow]>,
    st_instances: Shared<StProgram>,
}

impl Ladder<'_> {
    /// `arguments` are the operands that stand for the arguments of a macro type FB, by declaration row.
    /// The macro type is expanded at each call, so each one has its own edges.
    pub(crate) fn compile(
        &self,
        name: &str,
        instance: &str,
        arguments: &BTreeMap<i64, String>,
        edge: &mut usize,
        depth: usize,
    ) -> Result<Body> {
        let mut compiler = Compiler {
            instances: self.instances.clone(),
            fbd_instances: self.fbd_instances.clone(),
            st_instances: self.st_instances.clone(),
            ..Compiler::new(self.doc, self.rows)
        };
        let body = self.doc.fbd.as_ref().and_then(|section| section.ld_fbs.get(name)).ok_or("fb_body_unresolved")?;
        let macro_type = body.macro_type.ok_or_else(|| {
            format!("fb_type_unrecorded: this IR does not say whether {name} is a macro type FB; export the GX3 again")
        })?;
        if !macro_type {
            return compiler.compile_instance(name, instance, edge, depth).map(Body::Ld);
        }
        compiler.compile_ld_body(name, instance, arguments, edge, depth).map(|body| Body::Ld(Arc::new(body)))
    }
}

pub(crate) struct Compiler<'a> {
    pub(crate) label_slots: crate::memory::LabelSlots,
    initial_labels: Option<crate::initial::PreparedLabels>,
    doc: &'a TrialIr,
    rows: &'a BTreeMap<&'a Key, &'a gx3sim_ir::Row>,
    instances: Shared<LdFb>,
    fbd_instances: Shared<[FbdRow]>,
    st_instances: Shared<StProgram>,
    ld_functions: HashMap<String, Arc<LdFunction>>,
}

/// The outputs of one ladder call that the body writes at the end of their wire.
#[derive(Default)]
struct OwnOutputs {
    table: String,
    /// The operand in the body by declaration row.
    arguments: BTreeMap<i64, String>,
    cells: Vec<Arg>,
}

impl OwnOutputs {
    fn is_port(&self, row: i64, formal: &str) -> bool {
        formal.strip_prefix("_lid/").and_then(|own| own.strip_prefix(self.table.as_str())).and_then(|own| own.strip_prefix('/'))
            == Some(row.to_string().as_str())
    }
}

/// The declared type of the variable, structure member or array element.
fn declared_kind(labels: &gx3sim_ir::LabelShapes, raw: &str) -> Option<i64> {
    let name = if raw.starts_with("A{") { raw.rsplit_once(":i=[")?.0 } else { raw };
    let declared = &name[name.rfind("_lid/")?..];
    labels.declarations.get(declared.split('}').next()?)?.0
}

/// The declaration identifies the FB type; its enclosing instance identifies
/// the live child whose members and edge memory the compiled body addresses.
pub(crate) struct Caller<'a, 'ir> {
    pub compiler: &'a mut Compiler<'ir>,
    pub enclosing: Option<(&'a str, &'a str)>,
    /// In the body of a macro type FB, the operands of the call by declaration row.
    pub arguments: Option<&'a BTreeMap<i64, String>>,
}

impl Caller<'_, '_> {
    pub(crate) fn bind(&self, raw: &str) -> Result<String> {
        match self.enclosing {
            Some((table, owner)) => bind_body_operand(raw, table, owner, self.arguments),
            None => Ok(raw.into()),
        }
    }

    fn compile_ld_call(
        &mut self,
        row: &gx3sim_ir::Row,
        call: &LdCall,
        edge: &mut usize,
        mut compile_grid: impl FnMut(&str, &[Instruction], &mut usize) -> Result<Vec<Step>>,
        depth: usize,
    ) -> Result<(Vec<Step>, usize)> {
        let is_function = call.kind == "関数" && call.target_status == "function_table_equal";
        if !is_function && (call.kind != "FB" || call.target_status != "fb_instance_equal") {
            return Err(format!("unsupported FB/FC call: {}", call.type_name));
        }
        let mut nested_depth = 0;
        let mut steps = Vec::with_capacity(call.segments.len());
        let mut function = None;
        let mut gate = None;
        let mut own = if is_function { OwnOutputs::default() } else { self.own_outputs(call)? };
        let wired = Arc::new(WiredOutputs::new(std::mem::take(&mut own.cells)));
        // Where the body stands in `steps`, if it writes outputs itself.
        let mut invoked = None;
        for segment in &call.segments {
            let step = match segment.kind.as_str() {
                "enable_grid" if !is_function && steps.is_empty() && gate.is_none() => {
                    let grid = segment
                        .grid
                        .as_ref()
                        .filter(|grid| !grid.is_empty())
                        .ok_or("ld_fb_enable_missing")?;
                    let site = format!("{}#{}", row.key.1, segment.formal);
                    gate = Some(compile_grid(&site, grid, edge)?);
                    continue;
                }
                "input_grid" | "output_grid" => {
                    let grid = segment.grid.as_ref().ok_or("fb_grid_missing")?;
                    let site = format!("{}#{}", row.key.1, segment.formal);
                    let mut steps = compile_grid(&site, grid, edge)?;
                    if invoked.is_some() {
                        steps = steps.into_iter().flat_map(|step| [step, Step::wired_outputs(&wired, None)]).collect();
                    }
                    Step::grid(
                        Row {
                            key: row.key.clone(),
                            steps,
                            pointers: vec![],
                        },
                        segment.formal.clone(),
                    )
                }
                "output_value" if own.arguments.keys().any(|row| own.is_port(*row, &segment.formal)) => continue,
                "input_value" | "output_value" => {
                    let [MilEntry::Instruction(_), MilEntry::Instruction(mov)] =
                        segment.instructions.as_slice()
                    else {
                        return Err("value_port_unobserved".into());
                    };
                    let ([source, target], [a, b]) =
                        (mov.operands.as_slice(), mov.operand_types.as_slice())
                    else {
                        return Err("value_port_unobserved".into());
                    };
                    if mov.operation != "MOV"
                        || a != b
                        || !matches!(a.as_str(), "A" | "A16" | "A32" | "Ar32" | "Ass")
                    {
                        return Err(format!("value_port_unobserved: {}", mov.operation));
                    }
                    let source = self.bind(source)?;
                    let target = self.bind(target)?;
                    if a == "Ass" {
                        let capacity = segment.string_capacity.ok_or("string_argument_size_missing")?;
                        Step::copy_text_port(&source, &target, capacity, segment.formal.clone())?
                    } else {
                        Step::copy_port(
                            &source,
                            &target,
                            a,
                            self.compiler.doc,
                            segment.formal.clone(),
                        )?
                    }
                }
                "call" if is_function => {
                    let section = self.compiler.doc.fbd.as_ref().ok_or("fc_body_unresolved")?;
                    let unresolved = || format!("fc_body_unresolved: {}", call.target);
                    let id = call
                        .target
                        .strip_prefix("e{id=_pouid/")
                        .and_then(|raw| raw.strip_suffix('}'))
                        .ok_or_else(unresolved)?;
                    if depth >= MAX_CALL_DEPTH {
                        return Err(format!("function_call_depth: {}", call.type_name));
                    }
                    let compiled = if let Some(body) = section
                        .functions
                        .get(id)
                        .filter(|body| body.name == call.type_name)
                    {
                        FunctionBody::Fbd(UserFunction::compile(
                            id,
                            body,
                            &self.compiler.doc.labels,
                            section,
                            depth,
                            &mut CompileContext::Site(Caller {
                                compiler: self.compiler,
                                enclosing: None,
                                arguments: None,
                            }),
                        )?)
                    } else {
                        let body = section
                            .ld_functions
                            .get(id)
                            .filter(|body| body.name == call.type_name)
                            .ok_or_else(unresolved)?;
                        FunctionBody::Ld(self.compiler.compile_ld_function(id, &body.table)?)
                    };
                    nested_depth = nested_depth.max(compiled.depth());
                    function = Some((steps.len(), compiled));
                    continue;
                }
                "call" => {
                    self.compiler
                        .check_declaration(&call.type_name, &call.target)?;
                    let instance = self.bind(&call.target)?;
                    let section = self.compiler.doc.fbd.as_ref().ok_or("fb_body_unresolved")?;
                    let name = &call.type_name;
                    let body = if section.ld_fbs.contains_key(name) {
                        Body::Ld(
                            self.compiler
                                .compile_instance(name, &instance, edge, depth)?,
                        )
                    } else if section.fb_bodies.contains_key(name) {
                        Body::Fbd(
                            self.compiler
                                .compile_fbd_instance(name, &instance, edge, depth)?,
                        )
                    } else if !own.arguments.is_empty() {
                        invoked = Some(steps.len());
                        Body::St(Arc::new(self.compiler.compile_st_body(
                            name,
                            &instance,
                            edge,
                            own.arguments.clone(),
                            depth,
                        )?))
                    } else if section.st.fb_bodies.contains_key(name) {
                        Body::St(self.compiler.compile_st_instance(name, &instance, edge, depth)?)
                    } else {
                        return Err(format!("fb_body_unresolved: {name}"));
                    };
                    nested_depth = nested_depth.max(body.depth());
                    Step::invoke(body)
                }
                "input_unconnected"
                | "output_unconnected"
                | "input_grid_unconnected"
                | "output_grid_unconnected" => continue,
                kind => return Err(format!("unsupported FB/FC segment: {kind}")),
            };
            steps.push(step);
        }
        if let Some(at) = invoked.filter(|at| at + 1 < steps.len()) {
            let outputs = steps.split_off(at + 1);
            let copied = outputs.iter().flat_map(Step::port_targets).collect();
            steps.push(Step::wired_outputs(&wired, Some(copied)));
            for output in outputs {
                steps.extend([output, Step::wired_outputs(&wired, None)]);
            }
        }
        if let Some((at, body)) = function {
            let outputs = Row {
                key: row.key.clone(),
                steps: steps.split_off(at),
                pointers: Vec::new(),
            };
            steps.push(Step::function(body, outputs));
        }
        if let Some(mut gate) = gate {
            gate.push(Step::invoke_when_powered(Row {
                key: row.key.clone(),
                steps,
                pointers: vec![],
            }));
            steps = gate;
        }
        Ok((steps, nested_depth))
    }

    /// The numbers that a ladder wires from a macro type FB with a body in ST to one variable each. In GX Works3 the
    /// body writes that variable itself, and the instance keeps what it had. The other outputs, and those of an
    /// FB with another body, have not been compared: they are copied from the instance, as in the subroutine type.
    fn own_outputs(&self, call: &LdCall) -> Result<OwnOutputs> {
        let mut own = OwnOutputs::default();
        let Some(section) = self.compiler.doc.fbd.as_ref() else { return Ok(own) };
        let name = &call.type_name;
        if section.ld_fbs.contains_key(name) || section.fb_bodies.contains_key(name) {
            return Ok(own);
        }
        let Some(body) = section.st.fb_body(name)?.filter(|body| body.macro_type) else { return Ok(own) };
        let Some(classes) = section.table_classes.get(&body.table) else { return Ok(own) };
        let instance = self.bind(&call.target)?;
        let labels = &self.compiler.doc.labels;
        own.table.clone_from(&body.table);
        for (row, _) in classes.iter().filter(|(_, class)| class == "VAR_OUTPUT") {
            let mut ports = call.segments.iter().filter(|segment| own.is_port(*row, &segment.formal));
            let (Some(port), None) = (ports.next(), ports.next()) else { continue };
            // Another form goes on to the copy, which refuses it.
            let ("output_value", [MilEntry::Instruction(_), MilEntry::Instruction(mov)]) = (port.kind.as_str(), port.instructions.as_slice()) else {
                continue;
            };
            let ([source, target], [code, dest_code]) = (mov.operands.as_slice(), mov.operand_types.as_slice()) else { continue };
            if mov.operation != "MOV"
                || code != dest_code
                || !matches!(code.as_str(), "A16" | "A32" | "Ar32")
                || self.bind(source)? != format!("I{{b=l{{id={instance}}}:m=l{{id={}}}}}", port.formal)
            {
                continue;
            }
            let target = self.bind(target)?;
            let cell = Arg::for_ld(&target, code, true, labels)?;
            // The body takes the cell for a variable of the type of the output.
            let kind = declared_kind(labels, &port.formal);
            let actual = match cell.label_name() {
                Some(name) if kind.is_some() && declared_kind(labels, &target) == kind => name.to_owned(),
                None if !target.contains('{') && Arg::as_base(&target).is_some() => target,
                _ => continue,
            };
            own.arguments.insert(*row, actual);
            own.cells.push(cell);
        }
        Ok(own)
    }

    pub fn compile(
        &mut self,
        call: &FbCall,
        operands: &[String],
        edge: &mut usize,
        depth: usize,
    ) -> Result<Body> {
        let instance = self.bind(&call.instance)?;
        if operands != [instance.as_str()] {
            return Err("fb_frame_unobserved".into());
        }
        self.compiler.compile(call, &instance, edge, depth)
    }

    pub fn fbd_trace_site(&self, call: &FbCall) -> Option<Box<crate::fc_trace::SharedSite>> {
        let section = self.compiler.doc.fbd.as_ref()?;
        let name = call.target.as_deref()?;
        let table = match call.kind.as_deref()? {
            "ld" => section.ld_fbs.get(name)?.table.as_str(),
            "fbd" => section.fb_bodies.get(name)?.table.as_str(),
            "st" => section.st.fb_bodies.get(name)?.get("table")?.as_str()?,
            _ => return None,
        };
        let instance = self.bind(&call.instance).ok()?;
        let classes = section
            .table_classes
            .get(table)
            .map_or([].as_slice(), Vec::as_slice);
        Some(Box::new(crate::fc_trace::SharedSite::instance(
            &format!("fb/{name}"),
            table,
            &instance,
            &self.compiler.doc.labels,
            classes,
        )))
    }
}

impl<'a> Compiler<'a> {
    pub fn new(doc: &'a TrialIr, rows: &'a BTreeMap<&'a Key, &'a gx3sim_ir::Row>) -> Self {
        Self {
            label_slots: Default::default(),
            initial_labels: None,
            doc,
            rows,
            instances: Default::default(),
            fbd_instances: Default::default(),
            st_instances: Default::default(),
            ld_functions: HashMap::new(),
        }
    }

    pub(crate) fn ladder(&self) -> Ladder<'a> {
        Ladder {
            doc: self.doc,
            rows: self.rows,
            instances: self.instances.clone(),
            fbd_instances: self.fbd_instances.clone(),
            st_instances: self.st_instances.clone(),
        }
    }

    pub(crate) fn with_initial_labels(mut self, labels: crate::initial::PreparedLabels) -> Self {
        self.initial_labels = Some(labels);
        self
    }

    pub(crate) fn bind_arg(&mut self, arg: &mut crate::memory::Arg) {
        if let Some(initial) = &self.initial_labels {
            arg.bind_label(self.doc, initial, &mut self.label_slots);
        }
    }

    pub fn compile_ld_function(&mut self, pou_id: &str, table: &str) -> Result<Arc<LdFunction>> {
        let section = self.doc.fbd.as_ref().ok_or("function_body_unresolved")?;
        let body = section
            .ld_functions
            .get(pou_id)
            .ok_or("function_body_unresolved")?;
        if body.table != table || body.version != "ld-function-bodies-provisional-1" {
            return Err(format!("LD function binding differs: {}", body.name));
        }
        if let Some(compiled) = self.ld_functions.get(pou_id) {
            return Ok(compiled.clone());
        }
        let classes = section
            .table_classes
            .get(table)
            .ok_or("LD function formal classes missing")?;
        let mut saved = body
            .rows
            .iter()
            .map(|key| {
                self.rows
                    .get(key)
                    .copied()
                    .ok_or("function_body_row_unresolved")
            })
            .collect::<std::result::Result<Vec<_>, _>>()?;
        saved.sort_by(|a, b| {
            a.position
                .unwrap_or_default()
                .total_cmp(&b.position.unwrap_or_default())
                .then_with(|| a.key.1.cmp(&b.key.1))
        });
        let mut rows = Vec::with_capacity(saved.len());
        for row in saved {
            if row.stop.is_some() || row.call.is_some() {
                return Err(format!("function_body_row_unavailable: {:?}", row.key));
            }
            let steps = row
                .instructions
                .iter()
                .map(|inst| {
                    Step::compile_function(inst, &self.doc.labels)
                        .map_err(|e| format!("{} {:?} {}: {e}", body.name, row.key, inst.cell))
                })
                .collect::<Result<Vec<_>>>()?;
            rows.push(Row {
                key: row.key.clone(),
                steps,
                pointers: Vec::new(),
            });
        }
        let compiled = Arc::new(LdFunction {
            layout: Arc::new(FunctionLayout::new(table, classes)),
            rows,
            trace: crate::fc_trace::SharedSite::diagram(pou_id, table, &self.doc.labels, classes),
        });
        self.ld_functions.insert(pou_id.into(), compiled.clone());
        Ok(compiled)
    }

    fn check_declaration(&self, name: &str, declaration: &str) -> Result<()> {
        let section = self.doc.fbd.as_ref().ok_or("fb_body_unresolved")?;
        if section.fb_instances.get(declaration).map(String::as_str) != Some(name) {
            return Err(format!("fb_instance_unresolved: {declaration}"));
        }
        Ok(())
    }

    fn compile(
        &mut self,
        call: &FbCall,
        instance: &str,
        edge: &mut usize,
        depth: usize,
    ) -> Result<Body> {
        if let Some(reason) = &call.stop {
            return Err(reason.clone());
        }
        let name = call.target.as_deref().ok_or("fb_body_unresolved")?;
        self.check_declaration(name, &call.instance)?;
        match call.kind.as_deref() {
            Some("ld") => self
                .compile_instance(name, instance, edge, depth)
                .map(Body::Ld),
            Some("fbd") => self
                .compile_fbd_instance(name, instance, edge, depth)
                .map(Body::Fbd),
            Some("st") => self.compile_st_instance(name, instance, edge, depth).map(Body::St),
            Some("library") => {
                let section = self.doc.fbd.as_ref().ok_or("fb_body_unresolved")?;
                let definition = section.library_fbs.get(name).ok_or("fb_body_unresolved")?;
                Ok(Body::Library(Box::new(LibraryFb::compile(
                    name,
                    definition,
                    instance,
                    &self.doc.labels,
                )?)))
            }
            _ => Err(format!("unsupported FB call: {name} ({:?})", call.kind)),
        }
    }

    fn compile_st_instance(
        &mut self,
        name: &str,
        instance: &str,
        edge: &mut usize,
        depth: usize,
    ) -> Result<Arc<StProgram>> {
        if let Some(body) = self.st_instances.borrow().get(instance) {
            return Ok(body.clone());
        }
        let prepared = Arc::new(self.compile_st_body(name, instance, edge, BTreeMap::new(), depth)?);
        self.st_instances.borrow_mut().insert(instance.into(), prepared.clone());
        Ok(prepared)
    }

    /// The body for one call, with the operands that stand for its arguments by declaration row.
    fn compile_st_body(
        &self,
        name: &str,
        instance: &str,
        edge: &mut usize,
        arguments: BTreeMap<i64, String>,
        depth: usize,
    ) -> Result<StProgram> {
        let section = self.doc.fbd.as_ref().ok_or("fb_body_unresolved")?;
        let body = section.st.fb_body(name)?.ok_or("fb_body_unresolved")?;
        StProgram::compile_instance(&body, &self.doc.labels, instance, edge, section, self.ladder(), arguments, depth)
    }

    fn compile_fbd_instance(
        &mut self,
        name: &str,
        instance: &str,
        edge: &mut usize,
        depth: usize,
    ) -> Result<Arc<[FbdRow]>> {
        let section = self.doc.fbd.as_ref().ok_or("fb_body_unresolved")?;
        if depth >= MAX_CALL_DEPTH {
            return Err(format!("fb_call_depth: {name}"));
        }
        if let Some(body) = self.fbd_instances.borrow().get(instance) {
            // A global instance may also be reached from a deeper caller.
            if depth + FbdRow::body_depth(body) > MAX_CALL_DEPTH {
                return Err(format!("fb_call_depth: {name}"));
            }
            return Ok(body.clone());
        }
        let body = section.fb_bodies.get(name).ok_or("fb_body_unresolved")?;
        let mut prepared = Vec::with_capacity(body.rows.len());
        for (index, row) in body.rows.iter().enumerate() {
            let mut row = row.clone();
            let bind = |operand: &mut String| -> Result<()> {
                *operand = bind_operand(operand, &body.table, instance)?;
                Ok(())
            };
            for entry in &mut row.entries {
                if let MilEntry::Instruction(instruction) = entry {
                    for operand in &mut instruction.operands {
                        bind(operand)?;
                    }
                }
            }
            for frame in &mut row.binding.functions {
                for (_, operand, _) in frame.sources.iter_mut().chain(&mut frame.targets) {
                    bind(operand)?;
                }
            }
            let sheet = FbdSheet {
                key: (name.to_owned(), index.to_string()),
                row,
            };
            prepared.push(FbdRow::compile_at_depth(
                &sheet,
                &self.doc.labels,
                Some(section),
                edge,
                CompileContext::Site(Caller {
                    compiler: self,
                    enclosing: Some((&body.table, instance)),
                    arguments: None,
                }),
                depth + 1,
            )?);
        }
        let body: Arc<[_]> = prepared.into();
        self.fbd_instances.borrow_mut().insert(instance.into(), body.clone());
        Ok(body)
    }

    pub fn compile_ld_call(
        &mut self,
        row: &gx3sim_ir::Row,
        call: &LdCall,
        edge: &mut usize,
        compile_grid: impl FnMut(&str, &[Instruction], &mut usize) -> Result<Vec<Step>>,
    ) -> Result<Vec<Step>> {
        Caller {
            compiler: self,
            enclosing: None,
            arguments: None,
        }
        .compile_ld_call(row, call, edge, compile_grid, 0)
        .map(|(steps, _)| steps)
    }

    fn compile_instance(
        &mut self,
        name: &str,
        instance: &str,
        edge: &mut usize,
        depth: usize,
    ) -> Result<Arc<LdFb>> {
        if depth >= MAX_CALL_DEPTH {
            return Err(format!("fb_call_depth: {name}"));
        }
        if let Some(body) = self.instances.borrow().get(instance) {
            if depth + body.depth > MAX_CALL_DEPTH {
                return Err(format!("fb_call_depth: {name}"));
            }
            return Ok(body.clone());
        }
        let body = Arc::new(self.compile_ld_body(name, instance, &BTreeMap::new(), edge, depth)?);
        self.instances.borrow_mut().insert(instance.into(), body.clone());
        Ok(body)
    }

    /// The body for one instance. With `arguments`, for one call of a macro type FB.
    fn compile_ld_body(
        &mut self,
        name: &str,
        instance: &str,
        arguments: &BTreeMap<i64, String>,
        edge: &mut usize,
        depth: usize,
    ) -> Result<LdFb> {
        let section = self.doc.fbd.as_ref().ok_or("fb_body_unresolved")?;
        if depth >= MAX_CALL_DEPTH {
            return Err(format!("fb_call_depth: {name}"));
        }
        let body = section.ld_fbs.get(name).ok_or("fb_body_unresolved")?;
        let mut saved_rows = body
            .rows
            .iter()
            .map(|key| self.rows.get(key).copied().ok_or("fb_body_row_unresolved"))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        // The body table lists its rows, and the saved positions determine
        // execution order. In particular, M+P_2PIDH_ has rows moved in GX Works3.
        saved_rows.sort_by(|a, b| {
            a.position
                .unwrap_or_default()
                .total_cmp(&b.position.unwrap_or_default())
                .then_with(|| a.key.1.cmp(&b.key.1))
        });
        let mut rows = Vec::with_capacity(body.rows.len());
        let mut sites = HashMap::new();
        let mut body_depth = 1;
        let labels = &self.doc.labels;
        for row in saved_rows {
            if let Some(reason) = &row.stop {
                return Err(format!("{name} {:?}: {reason}", row.key));
            }
            let mut compile_steps =
                |scope: &str, instructions: &[Instruction], edge: &mut usize| {
                    let mut steps = Vec::with_capacity(instructions.len());
                    for inst in instructions {
                        let mut bound = inst.clone();
                        for operand in bound.operands.iter_mut().filter(|operand| operand.type_code != "p") {
                            operand.operand = bind_body_operand(&operand.operand, &body.table, instance, Some(arguments))?;
                        }
                        let site = sites
                            .entry((scope.to_owned(), inst.cell.clone()))
                            .or_insert(*edge);
                        if *site == *edge {
                            *edge = edge.checked_add(1).ok_or("edge index overflow")?;
                        }
                        steps.push(
                            Step::compile(&bound, *site, labels)
                                .map_err(|e| format!("{name} {:?} {}: {e}", row.key, inst.cell))?,
                        );
                    }
                    Ok(steps)
                };
            let steps = if let Some(call) = &row.call {
                let (steps, nested_depth) = Caller {
                    compiler: self,
                    enclosing: Some((&body.table, instance)),
                    arguments: Some(arguments),
                }
                .compile_ld_call(row, call, edge, compile_steps, depth + 1)
                .map_err(|error| format!("{name} {:?}: {error}", row.key))?;
                body_depth = body_depth.max(1 + nested_depth);
                steps
            } else {
                compile_steps(&row.key.1, &row.instructions, edge)?
            };
            rows.push(Row {
                key: row.key.clone(),
                steps,
                pointers: row
                    .pointers
                    .iter()
                    .map(|(pointer, _)| pointer.clone())
                    .collect(),
            });
        }
        resolve_targets(&mut rows);
        Ok(LdFb {
            rows,
            depth: body_depth,
        })
    }
}

pub(crate) fn bind_instruction(
    inst: &Instruction,
    table: &str,
    instance: &str,
) -> Result<Instruction> {
    let mut bound = inst.clone();
    for operand in &mut bound.operands {
        if operand.type_code != "p" {
            operand.operand = bind_operand(&operand.operand, table, instance)?;
        }
    }
    Ok(bound)
}

/// The same in the body of a macro type FB, where `arguments` gives the operand of the call for each
/// declaration row that stands for it.
pub(crate) fn bind_macro_operand(
    raw: &str,
    table: &str,
    instance: &str,
    arguments: &BTreeMap<i64, String>,
) -> Result<String> {
    let argument = |own: &str| {
        let row = own.strip_prefix("_lid/")?.strip_prefix(table)?.strip_prefix('/')?;
        arguments.get(&row.parse().ok()?)
    };
    if let Some(actual) = argument(raw) {
        return Ok(actual.clone());
    }
    let mut bound = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(index) = rest.find("l{id=") {
        let (before, label) = rest.split_at(index);
        let end = label.find('}').ok_or("instance_operand_unobserved")?;
        bound.push_str(before);
        match argument(&label[5..end]) {
            Some(actual) if !before.ends_with(":m=") && !before.ends_with('p') => {
                bound.push_str(&crate::memory::Arg::as_base(actual).ok_or_else(|| {
                    format!("unsupported use of the macro FB argument {actual} in {raw}")
                })?);
            }
            _ => bound.push_str(&label[..=end]),
        }
        rest = &label[end + 1..];
    }
    bound.push_str(rest);
    bind_operand(&bound, table, instance)
}

/// The operand in a body, with the arguments that a macro type FB uses themselves, if there are any.
fn bind_body_operand(raw: &str, table: &str, instance: &str, arguments: Option<&BTreeMap<i64, String>>) -> Result<String> {
    match arguments.filter(|arguments| !arguments.is_empty()) {
        Some(arguments) => bind_macro_operand(raw, table, instance, arguments),
        None => bind_operand(raw, table, instance),
    }
}

pub(crate) fn bind_operand(raw: &str, table: &str, instance: &str) -> Result<String> {
    let prefix = format!("_lid/{table}/");
    let member = |own: &str| format!("I{{b=l{{id={instance}}}:m=l{{id={own}}}}}");
    if let Some(row) = raw.strip_prefix(&prefix) {
        if row.parse::<i64>().is_ok() {
            return Ok(member(raw));
        }
    }
    if !raw.contains(&prefix) {
        return Ok(raw.into());
    }
    let mut rest = raw;
    let mut bound = String::with_capacity(raw.len());
    let label_prefix = format!("l{{id={prefix}");
    while let Some(index) = rest.find(&label_prefix) {
        let (before, label) = rest.split_at(index);
        let end = label.find('}').ok_or("instance_operand_unobserved")?;
        let own = &label[5..end];
        bound.push_str(before);
        if before.ends_with(":m=") || before.ends_with('p') {
            bound.push_str(&label[..=end]);
        } else {
            if own[prefix.len()..].parse::<i64>().is_err() {
                return Err(format!("instance_operand_unobserved: {raw}"));
            }
            bound.push_str(&format!("l{{id={}}}", member(own)));
        }
        rest = &label[end + 1..];
    }
    if rest.contains(&prefix) {
        return Err(format!("instance_operand_unobserved: {raw}"));
    }
    bound.push_str(rest);
    Ok(bound)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gx3sim_ir::fbd::FbBody;
    use std::path::Path;

    #[test]
    fn a_macro_body_uses_the_operands_of_the_call() {
        let arguments = BTreeMap::from([
            (1, "D105".to_owned()),
            (2, "_lid/7/3".to_owned()),
            (3, "I{b=l{id=_lid/7/4}:m=l{id=_lid/8/1}}".to_owned()),
            (4, "W1A".to_owned()),
            (5, "I{b=l{id=_lid/7/4}:m=pl{id=_lid/6/2}}".to_owned()),
        ]);
        let bind = |raw: &str| bind_macro_operand(raw, "9", "_lid/5/1", &arguments).unwrap();
        let bit = |base: &str| format!("M{{b={base}:m=c{{s=Dots:v=3}}}}");
        let own = |row: i64| bit(&format!("l{{id=_lid/9/{row}}}"));
        assert_eq!(bind("_lid/9/1"), "D105");
        assert_eq!(bind(&own(1)), bit("d{s=D:a=105:vt=nn}"));
        assert_eq!(bind(&own(2)), bit("l{id=_lid/7/3}"));
        assert_eq!(bind(&own(3)), bit("l{id=I{b=l{id=_lid/7/4}:m=l{id=_lid/8/1}}}"));
        assert_eq!(bind(&own(4)), bit("d{s=W:a=26:vt=nn}"));
        for raw in [own(1), own(2), own(3), own(4)] {
            crate::memory::Arg::parse(&bind(&raw), "Abl", true).unwrap();
        }
        // A member of a structure that is an argument, by itself and in another structure.
        let member = |row: i64| bind(&format!("I{{b=l{{id=_lid/9/{row}}}:m=pl{{id=_lid/3/1}}}}"));
        assert_eq!(member(2), "I{b=l{id=_lid/7/3}:m=pl{id=_lid/3/1}}");
        assert_eq!(member(5), "I{b=I{b=l{id=_lid/7/4}:m=pl{id=_lid/6/2}}:m=pl{id=_lid/3/1}}");
        for row in [2, 5] {
            crate::memory::Arg::parse(&member(row), "A16", true).unwrap();
        }
        // The other rows belong to the instance, and other tables are left alone.
        assert_eq!(bind("_lid/9/6"), bind_operand("_lid/9/6", "9", "_lid/5/1").unwrap());
        assert_eq!(bind(&own(6)), bind_operand(&own(6), "9", "_lid/5/1").unwrap());
        assert_eq!(bind("_lid/90/1"), "_lid/90/1");
    }

    #[test]
    fn ld_function_reads_current_formals_without_edge_state() {
        use crate::memory::{Arg, Scalar};

        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/relay.json");
        let doc = gx3sim_ir::read_ir(path).unwrap();
        assert!(Step::compile_function(&doc.rows[0].instructions[0], &doc.labels).is_err());
        let mut contact = doc.rows[1].instructions[0].clone();
        contact.operands[0].operand = "_lid/10/1".into();
        let mut coil = doc.rows[0].instructions[1].clone();
        coil.operands[0].operand = "_lid/10/-1".into();
        let function = LdFunction {
            layout: Arc::new(FunctionLayout::new("10", &[(1, "VAR_INPUT".into())])),
            trace: crate::fc_trace::SharedSite::diagram("10", "10", &doc.labels, &[]),
            rows: vec![Row {
                key: doc.rows[0].key.clone(),
                steps: vec![
                    Step::compile_function(&contact, &doc.labels).unwrap(),
                    Step::compile_function(&coil, &doc.labels).unwrap(),
                ],
                pointers: vec![],
            }],
        };
        let input = Arg::parse("_lid/10/1", "Abl", true).unwrap();
        let output = Arg::parse("_lid/10/-1", "Abl", false).unwrap();
        let unwritten = Arg::parse("_lid/10/2", "Abl", true).unwrap();
        let mut memory = Memory::default();
        memory.write(&unwritten, Scalar::Bool(true)).unwrap();
        memory
            .with_function_scope(|memory| {
                for value in [true, false, true] {
                    let value = Scalar::Bool(value);
                    memory.write(&input, value)?;
                    function.run(memory)?;
                    assert_eq!(memory.read(&output)?, value);
                    assert!(memory.read(&unwritten).is_err());
                }
                Ok(())
            })
            .unwrap();
        let (result, trace) = crate::fc_trace::capture("10", || {
            memory.with_function_scope(|memory| {
                for value in [true, false] {
                    memory.write(&input, Scalar::Bool(value))?;
                    function.run_at(memory, "LD test")?;
                }
                Ok(())
            })
        });
        result.unwrap();
        let trace = serde_json::to_value(trace).unwrap();
        let calls = trace["calls"].as_array().unwrap();
        assert_eq!(calls.len(), 2);
        for (call, value) in calls.iter().zip([true, false]) {
            let events = call["events"].as_array().unwrap();
            assert_eq!(events[0]["circuit"]["language"], "LD");
            assert_eq!(events[0]["rail"], value);
            assert_eq!(events[0]["reads"][0]["target"], "_lid/10/1");
            assert_eq!(events[0]["reads"][0]["reading"]["value"], value);
            assert_eq!(events[1]["target"], "_lid/10/-1");
            assert_eq!(events[1]["after"]["value"], value);
            assert_eq!(events[2]["rail"], value);
        }
    }

    #[test]
    fn ld_call_row_runs_an_ld_function_between_its_value_ports() {
        use crate::memory::{Arg, Scalar};
        use gx3sim_ir::fbd::LdFunctionBody;

        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ld-call.json.gz");
        let mut doc = gx3sim_ir::read_ir(path).unwrap();
        let section = doc.fbd.as_mut().unwrap();
        // The fixture's word row is MOV from formal 4 to formal 5.
        section.ld_functions.insert(
            "7".into(),
            LdFunctionBody {
                table: "2".into(),
                name: "Copy".into(),
                version: "ld-function-bodies-provisional-1".into(),
                rows: vec![doc.rows.last().unwrap().key.clone()],
            },
        );
        section.table_classes.insert(
            "2".into(),
            vec![(4, "VAR_INPUT".into()), (5, "VAR_OUTPUT".into())],
        );
        let call = doc.rows[0].call.as_mut().unwrap();
        call.kind = "関数".into();
        call.type_name = "Copy".into();
        call.target = "e{id=_pouid/7}".into();
        call.target_status = "function_table_equal".into();
        call.segments
            .retain(|s| matches!(s.kind.as_str(), "input_value" | "call" | "output_value"));
        for segment in &mut call.segments {
            if let Some(MilEntry::Instruction(mov)) = segment.instructions.last_mut() {
                let formal_index = usize::from(segment.kind == "input_value");
                mov.operands[formal_index] = segment.formal.clone();
            }
        }
        let rows = doc.rows.iter().map(|row| (&row.key, row)).collect();
        let mut compiler = Compiler::new(&doc, &rows);
        let row = &doc.rows[0];
        let steps = compiler
            .compile_ld_call(
                row,
                row.call.as_ref().unwrap(),
                &mut 0,
                |_, _, _| unreachable!(),
            )
            .unwrap();
        let caller = Row {
            key: row.key.clone(),
            steps,
            pointers: vec![],
        };
        let mut memory = Memory::default();
        let source = Arg::parse("D0", "A16", true).unwrap();
        let target = Arg::parse("D10", "A16", false).unwrap();
        for value in [13, 0, 29] {
            memory.write(&source, Scalar::Int(value)).unwrap();
            caller
                .resume(&mut memory, &mut [], &mut RowState::default())
                .unwrap();
            assert_eq!(memory.read(&target).unwrap(), Scalar::Int(value));
        }
    }

    /// A ladder calls an FB with `Next := Given + 1;` in ST and wires Next to D10. In the CPU simulator of GX Works3 the
    /// instance of the macro type keeps its own Next at 0.
    #[test]
    fn a_ladder_wires_a_number_of_a_macro_fb_to_the_variable_itself() {
        use crate::memory::Scalar;
        use serde_json::json;

        let run = |change: &dyn Fn(&mut TrialIr)| -> Result<(i64, i64)> {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ld-call.json.gz");
            let mut doc = gx3sim_ir::read_ir(path).unwrap();
            doc.labels.declarations.extend([("_lid/7/1".into(), (Some(2), vec![])), ("_lid/7/2".into(), (Some(4), vec![]))]);
            let section = doc.fbd.as_mut().unwrap();
            let node = |kind: &str, value: &str, start: i64, end: i64, children: serde_json::Value| {
                json!({"kind": kind, "value": value, "start": start, "end": end, "children": children})
            };
            let types = json!(["A16u", "A16u", "A16u"]);
            section.st.fb_bodies.insert("Gives".into(), json!({
                "name": "Gives", "table": "2", "version": gx3sim_ir::st::BODY_VERSION, "macro_type": true,
                "models": {"call": "st-calls-provisional-1", "constant": "st-constants-provisional-1",
                    "control": "st-control-provisional-1", "empty": "st-empty-provisional-1",
                    "function": "st-user-functions-provisional-1", "operator": "st-operators-provisional-1"},
                "statements": [node("assign", ":=", 0, 17, json!([
                    node("name", "Next", 0, 4, json!([])),
                    node("binary", "+", 8, 17, json!([node("name", "Given", 8, 13, json!([])), node("number", "1", 16, 17, json!([]))])),
                ]))],
                "operators": {"status": "bound", "construct_operations": [], "constructs": [], "control": null,
                    "assignments": [{"condition_load": false, "start": 0, "end": 17, "operand_types": types, "operation": "StAddOp",
                        "position": 1, "reason": "", "source_kind": "", "status": "fused"}],
                    "operators": [{"arity": 2, "start": 8, "end": 17, "operand_kinds": ["label", "constant"], "operand_types": types,
                        "operation": "StAddOp", "operator": "+", "position": 1, "reason": "", "result": "assignment_target", "status": "bound"}]},
                "calls": null, "labels": [[0, 4, "_lid/2/5"], [8, 13, "_lid/2/4"]], "members": [], "devices": [],
                "shapes": {}, "string_limits": {}, "lines": [0]
            }));
            section.table_classes.insert(
                "2".into(),
                [(1, "VAR_INPUT"), (3, "VAR_OUTPUT"), (4, "VAR_INPUT"), (5, "VAR_OUTPUT")].map(|(row, class)| (row, class.to_owned())).into(),
            );
            section.fb_instances.insert("_lid/1/1".into(), "Gives".into());
            doc.rows[0].call.as_mut().unwrap().type_name = "Gives".into();
            change(&mut doc);
            let rows = doc.rows.iter().map(|row| (&row.key, row)).collect();
            let mut compiler = Compiler::new(&doc, &rows);
            let row = &doc.rows[0];
            let steps = compiler.compile_ld_call(row, row.call.as_ref().unwrap(), &mut 0, |_, instructions, edge| {
                instructions.iter().map(|inst| Step::compile(inst, *edge, &doc.labels)).collect()
            })?;
            let caller = Row { key: row.key.clone(), steps, pointers: vec![] };
            let arg = |raw: &str| Arg::parse(raw, "A16", true).unwrap();
            let mut memory = Memory::default();
            memory.write(&arg("D0"), Scalar::Int(13)).unwrap();
            memory.write(&arg("D20"), Scalar::Int(99)).unwrap();
            memory.write(&arg("Z0"), Scalar::Int(2)).unwrap();
            memory.write(&arg("D31"), Scalar::Int(14)).unwrap();
            for (label, device) in [("_lid/7/3", 9), ("_lid/7/4", 11)] {
                memory.label_device_aliases.insert(label.into(), ("D".into(), device));
                memory.assigned_string_sizes.insert(label.into(), 4);
            }
            let text = Arg::parse("I{b=l{id=_lid/1/1}:m=l{id=_lid/2/8}}", "Ass", true).unwrap();
            memory.write_text_with_limit(&text, b"ABCD".to_vec(), 4).unwrap();
            let on = Arg::parse("I{b=l{id=_lid/1/1}:m=l{id=_lid/2/3}}", "Abl", true).unwrap();
            memory.write(&on, Scalar::Bool(true)).unwrap();
            caller.resume(&mut memory, &mut [], &mut RowState::default())?;
            let target = doc.rows[0].call.as_ref().unwrap().segments.iter().find_map(|segment| wired(segment).map(|mov| mov.operands[1].clone())).unwrap();
            let read = |raw: &str| memory.read(&arg(raw)).unwrap().integer().unwrap();
            Ok((read(&target), read("I{b=l{id=_lid/1/1}:m=l{id=_lid/2/5}}")))
        };
        fn wired(segment: &gx3sim_ir::CallSegment) -> Option<&gx3sim_ir::fbd::MilInstruction> {
            match (segment.kind.as_str(), segment.instructions.last()) {
                ("output_value", Some(MilEntry::Instruction(mov))) => Some(mov),
                _ => None,
            }
        }
        let to = |target: &'static str| {
            move |doc: &mut TrialIr| {
                for segment in &mut doc.rows[0].call.as_mut().unwrap().segments {
                    if let ("output_value", Some(MilEntry::Instruction(mov))) = (segment.kind.as_str(), segment.instructions.last_mut()) {
                        mov.operands[1] = target.into();
                    }
                }
            }
        };
        let class = |doc: &mut TrialIr, class: &str| {
            doc.fbd.as_mut().unwrap().table_classes.get_mut("2").unwrap()[3].1 = class.into();
        };
        // The body writes the device, or the label of the same type.
        assert_eq!(run(&|_| {}), Ok((14, 0)));
        assert_eq!(run(&to("_lid/7/1")), Ok((14, 0)));
        // The rest is copied from the instance: a label of another type, a retained output, the subroutine type.
        assert_eq!(run(&to("_lid/7/2")), Ok((14, 14)));
        assert_eq!(run(&|doc| class(doc, "VAR_OUTPUT_RETAIN")), Ok((14, 14)));
        assert_eq!(
            run(&|doc| doc.fbd.as_mut().unwrap().st.fb_bodies.get_mut("Gives").unwrap()["macro_type"] = json!(false)),
            Ok((14, 14))
        );
        // Another instruction or another type of the port is refused, as in a copy.
        let mov = |change: &'static dyn Fn(&mut gx3sim_ir::fbd::MilInstruction)| {
            move |doc: &mut TrialIr| {
                for segment in &mut doc.rows[0].call.as_mut().unwrap().segments {
                    if let ("output_value", Some(MilEntry::Instruction(mov))) = (segment.kind.as_str(), segment.instructions.last_mut()) {
                        change(mov);
                    }
                }
            }
        };
        assert!(run(&mov(&|mov| mov.operation = "INC".into())).unwrap_err().contains("value_port_unobserved"));
        assert!(run(&mov(&|mov| mov.operand_types[1] = "A32".into())).unwrap_err().contains("value_port_unobserved"));
        // Y0 is the coil of the other output of the same call.
        let coil = |target: &'static str| {
            move |doc: &mut TrialIr| {
                for segment in &mut doc.rows[0].call.as_mut().unwrap().segments {
                    if segment.kind == "output_grid" {
                        segment.grid.as_mut().unwrap().last_mut().unwrap().operands[0].operand = target.into();
                    }
                }
            }
        };
        assert_eq!(run(&coil("M{b=d{s=D:a=11:vt=nn}:m=c{s=Dots:v=0}}")), Ok((14, 0)));
        let error = run(&coil("M{b=d{s=D:a=10:vt=nn}:m=c{s=Dots:v=0}}")).unwrap_err();
        assert!(error.contains("fb_wired_output_overlap: a macro FB writes D10,"), "{error}");
        // `BMOV D20 <target> K2` in that grid, whose last operand is no target.
        let block = |target: &'static str| {
            move |doc: &mut TrialIr| {
                for segment in &mut doc.rows[0].call.as_mut().unwrap().segments {
                    if segment.kind == "output_grid" {
                        let step = segment.grid.as_mut().unwrap().last_mut().unwrap();
                        (step.operation, step.ld_operation) = ("BMOV".into(), "BMOV".into());
                        step.model = serde_json::from_value(json!({"name": "block_move", "version": "ld-blocks-provisional-1", "pulse": false})).unwrap();
                        step.operands = ["D20", target, "c{s=K_1:v=2:t=2:si=s}"]
                            .map(|raw| gx3sim_ir::Operand { operand: raw.into(), type_code: "A16".into() })
                            .into();
                    }
                }
            }
        };
        assert_eq!(run(&block("D11")), Ok((14, 0)));
        for target in ["D9", "D10"] {
            assert!(run(&block(target)).unwrap_err().contains("fb_wired_output_overlap"), "{target}");
        }
        // `BMOV D20 D10 K2`, `MOV D10 D30` and `MOV D31 D10` in that grid: D10 has its value again at the end.
        let carried = |doc: &mut TrialIr| {
            block("D10")(doc);
            for segment in &mut doc.rows[0].call.as_mut().unwrap().segments {
                if segment.kind == "output_grid" {
                    let grid = segment.grid.as_mut().unwrap();
                    for (at, operands) in [["D10", "D30"], ["D31", "D10"]].into_iter().enumerate() {
                        let mut step = grid.last().unwrap().clone();
                        (step.cell, step.operation, step.ld_operation) = (format!("{},0", at + 2), "MOV".into(), "MOV".into());
                        step.model = serde_json::from_value(
                            json!({"name": "transfer", "version": "ld-contacts-provisional-1", "pulse": false}),
                        )
                        .unwrap();
                        step.operands = operands.map(|raw| gx3sim_ir::Operand { operand: raw.into(), type_code: "A16".into() }).into();
                        grid.push(step);
                    }
                }
            }
        };
        assert!(run(&carried).unwrap_err().contains("fb_wired_output_overlap: a macro FB writes D10,"));
        // A retained output is copied to a device with an index.
        let port = |row: i64, class: &'static str, target: &'static str| {
            move |doc: &mut TrialIr| {
                doc.labels.declarations.insert(format!("_lid/2/{row}"), (Some(2), vec![]));
                doc.fbd.as_mut().unwrap().table_classes.get_mut("2").unwrap().push((row, class.into()));
                let segments = &mut doc.rows[0].call.as_mut().unwrap().segments;
                let own = segments.iter().find(|segment| segment.kind == "output_value").unwrap();
                let (Some(MilEntry::Instruction(load)), Some(MilEntry::Instruction(mov))) = (own.instructions.first(), own.instructions.last()) else {
                    panic!()
                };
                let mut mov = mov.clone();
                mov.operands = vec![format!("I{{b=l{{id=_lid/1/1}}:m=l{{id=_lid/2/{row}}}}}"), target.into()];
                let port = gx3sim_ir::CallSegment {
                    kind: "output_value".into(), formal: format!("_lid/2/{row}"), actual: target.into(),
                    instructions: vec![MilEntry::Instruction(load.clone()), MilEntry::Instruction(mov)],
                    disconnected_cells: vec![], grid: None, string_capacity: None,
                };
                segments.push(port);
            }
        };
        let copied = |target| port(6, "VAR_OUTPUT_RETAIN", target);
        assert_eq!(run(&copied("M{b=d{s=D:a=9:vt=nn}:m=d{s=Zs:a=0:vt=nn}}")), Ok((14, 0)));
        assert!(run(&copied("M{b=d{s=D:a=8:vt=nn}:m=d{s=Zs:a=0:vt=nn}}")).unwrap_err().contains("fb_wired_output_overlap"));
        // "ABCD" in a STRING(4) takes the word after its first one. The labels lie at D9 and D11.
        let text = |target: &'static str| {
            move |doc: &mut TrialIr| {
                port(8, "VAR_OUTPUT", target)(doc);
                let segment = doc.rows[0].call.as_mut().unwrap().segments.last_mut().unwrap();
                segment.string_capacity = Some(4);
                if let Some(MilEntry::Instruction(mov)) = segment.instructions.last_mut() {
                    mov.operand_types = vec!["Ass".into(), "Ass".into()];
                }
            }
        };
        assert_eq!(run(&text("l{id=_lid/7/4}")), Ok((14, 0)));
        assert!(run(&text("l{id=_lid/7/3}")).unwrap_err().contains("fb_wired_output_overlap: a macro FB writes D10,"));
        // The body writes 14 to Z0, which was 2: the copy goes to 14 after its base. Both cells there are 0.
        let moved = |base: &'static str| {
            move |doc: &mut TrialIr| {
                to("Z0")(doc);
                port(7, "VAR_OUTPUT", "D44")(doc);
                port(6, "VAR_OUTPUT_RETAIN", base)(doc);
            }
        };
        assert_eq!(run(&moved("M{b=d{s=D:a=42:vt=nn}:m=d{s=Zs:a=0:vt=nn}}")), Ok((14, 0)));
        let error = run(&moved("M{b=d{s=D:a=30:vt=nn}:m=d{s=Zs:a=0:vt=nn}}")).unwrap_err();
        assert!(error.contains("a macro FB writes D44,"), "{error}");
    }

    #[test]
    fn a_macro_ladder_has_its_own_edges_at_each_call_from_st() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ld-call.json.gz");
        for macro_type in [false, true] {
            let mut doc = gx3sim_ir::read_ir(&path).unwrap();
            let rows = vec![doc.rows[0].key.clone()];
            let body = gx3sim_ir::fbd::LdFbBody { table: "1".into(), rows, macro_type: Some(macro_type) };
            doc.fbd.as_mut().unwrap().ld_fbs.insert("Parent".into(), body);
            let rows = doc.rows.iter().map(|row| (&row.key, row)).collect();
            let compiler = Compiler::new(&doc, &rows);
            let mut edges = 0;
            let mut compile = || {
                compiler.ladder().compile("Parent", "_lid/9/1", &BTreeMap::new(), &mut edges, 1).unwrap();
                edges
            };
            let (first, second) = (compile(), compile());
            assert!(first > 0);
            assert_eq!(second > first, macro_type);
        }
        // An IR from before the type was recorded: the calls from ST were refused, and still are.
        let body = |value| serde_json::from_value::<gx3sim_ir::fbd::LdFbBody>(value).unwrap();
        assert_eq!(body(serde_json::json!({"table": "1", "rows": [], "macro_type": false})).macro_type, Some(false));
        let mut doc = gx3sim_ir::read_ir(&path).unwrap();
        doc.fbd.as_mut().unwrap().ld_fbs.insert("Parent".into(), body(serde_json::json!({"table": "1", "rows": [doc.rows[0].key]})));
        let rows = doc.rows.iter().map(|row| (&row.key, row)).collect();
        let error = Compiler::new(&doc, &rows).ladder().compile("Parent", "_lid/9/1", &BTreeMap::new(), &mut 0, 1).err();
        assert!(error.unwrap().starts_with("fb_type_unrecorded"));
    }

    #[test]
    fn nested_ld_ports_and_timers_use_the_full_instance_path() {
        use crate::memory::{Arg, Scalar};
        use gx3sim_ir::fbd::LdFbBody;

        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ld-call.json.gz");
        let mut doc = gx3sim_ir::read_ir(path).unwrap();
        let row = &doc.rows[0];
        let section = doc.fbd.as_mut().unwrap();
        section.ld_fbs.insert(
            "Parent".into(),
            LdFbBody {
                table: "1".into(),
                rows: vec![row.key.clone()],
                macro_type: None,
            },
        );
        let rows = doc.rows.iter().map(|row| (&row.key, row)).collect();
        let mut compiler = Compiler::new(&doc, &rows);
        let mut edge_count = 0;
        let first = compiler
            .compile_instance("Parent", "_lid/9/1", &mut edge_count, 14)
            .unwrap();
        let second = compiler
            .compile_instance("Parent", "_lid/9/2", &mut edge_count, 0)
            .unwrap();
        assert_eq!(first.depth, 2);
        assert_eq!(
            compiler
                .compile_instance("Parent", "_lid/9/1", &mut edge_count, 15)
                .err()
                .as_deref(),
            Some("fb_call_depth: Parent")
        );

        let mut edges = vec![false; edge_count];
        let mut memory = Memory::default();
        memory.timer_units_ms = Some((100.0, 1.0));
        let arg = |raw, code| Arg::parse(raw, code, true).unwrap();
        for (body, previous, now, enabled, word, contact) in [
            (&first, 0.0, 0.0, true, 13, false),
            (&second, 0.0, 100.0, true, 29, false),
            (&first, 0.0, 200.0, true, 42, true),
            (&second, 100.0, 200.0, true, 37, true),
            (&first, 200.0, 300.0, false, 7, false),
            (&second, 200.0, 300.0, true, 0, true),
        ] {
            memory.previous_scan_ms = previous;
            memory.now_ms = now;
            memory
                .write(&arg("X0", "Abl"), Scalar::Bool(enabled))
                .unwrap();
            memory.write(&arg("D0", "A16"), Scalar::Int(word)).unwrap();
            body.run(&mut memory, &mut edges).unwrap();
            assert_eq!(
                memory.read(&arg("Y0", "Abl")).unwrap(),
                Scalar::Bool(contact)
            );
            assert_eq!(memory.read(&arg("D10", "A16")).unwrap(), Scalar::Int(word));
        }
    }

    #[test]
    fn nested_instances_share_edges_only_for_the_same_path_and_obey_depth_on_cache_hits() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/ld-fb.json.gz");
        let mut doc = gx3sim_ir::read_ir(path).unwrap();
        let section = doc.fbd.as_mut().unwrap();
        let error = FbdRow::compile_at_depth(
            &section.sheets[0],
            &doc.labels,
            Some(section),
            &mut 0,
            CompileContext::Standalone(None),
            1,
        )
        .err()
        .unwrap();
        assert!(error.contains("function_edge_memory_not_modelled"));
        // The fixture's worksheet calls two instances in table 1. Use it as
        // an FB body so each parent owns both of those child declarations.
        let mut outer = section.sheets[0].row.clone();
        for call in &mut outer.binding.fb_calls {
            call.kind = Some("fbd".into());
            call.target = Some("Inner".into());
            section
                .fb_instances
                .insert(call.instance.clone(), "Inner".into());
        }
        let mut inner = outer.clone();
        inner.binding.fb_calls.clear();
        inner.entries.truncate(1);
        let MilEntry::Instruction(mut rising) = inner.entries[0].clone() else {
            panic!("expected the fixture's initial SM400 load");
        };
        rising.position += 1;
        rising.logic_type = "a".into();
        rising.condition = "p".into();
        inner.entries.push(MilEntry::Instruction(rising));
        section.fb_bodies.insert(
            "Inner".into(),
            FbBody {
                table: "20".into(),
                rows: vec![inner],
            },
        );
        section.fb_bodies.insert(
            "Outer".into(),
            FbBody {
                table: "1".into(),
                rows: vec![outer],
            },
        );
        let rows = BTreeMap::new();
        let mut compiler = Compiler::new(&doc, &rows);
        let mut edges = 0;
        let first = compiler
            .compile_fbd_instance("Outer", "_lid/10/1", &mut edges, 14)
            .unwrap();
        let repeated = compiler
            .compile_fbd_instance("Outer", "_lid/10/1", &mut edges, 0)
            .unwrap();
        assert!(Arc::ptr_eq(&first, &repeated));
        assert_eq!(edges, 2);
        compiler
            .compile_fbd_instance("Outer", "_lid/10/2", &mut edges, 0)
            .unwrap();
        assert_eq!(edges, 4);
        assert_eq!(
            compiler
                .compile_fbd_instance("Outer", "_lid/10/1", &mut edges, 15)
                .err()
                .as_deref(),
            Some("fb_call_depth: Outer")
        );
    }
}

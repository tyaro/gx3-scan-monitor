//! Recover reordered cell sites from the current ladder's series/parallel wiring.
use super::{fields, items, matches_cell, number, req, Cell, Read, Step, Template};
use std::collections::{BTreeMap, BTreeSet};

type Point = (usize, usize);
const RAIL: Point = (usize::MAX, 0);
fn point(s: &str) -> Read<Point> {
    let (x, y) = s.split_once(',').ok_or("invalid LD grid position")?;
    Ok((number(x)?, number(y)?))
}
fn root(wires: &BTreeMap<Point, Point>, mut p: Point) -> Point {
    while let Some(next) = wires.get(&p) {
        p = *next
    }
    p
}
fn wire(wires: &mut BTreeMap<Point, Point>, a: Point, b: Point) {
    let a = root(wires, a);
    let b = root(wires, b);
    if a != b {
        wires.insert(a, b);
    }
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Edge {
    start: Point,
    end: Point,
    cell: usize,
}
fn reach(edges: &[Edge], start: Point, back: bool, omit: Option<Point>) -> BTreeSet<Point> {
    let mut visited = BTreeSet::from([start]);
    let mut pending = vec![start];
    while let Some(current) = pending.pop() {
        for e in edges {
            let (here, there) = if back {
                (e.end, e.start)
            } else {
                (e.start, e.end)
            };
            if here == current && Some(here) != omit && Some(there) != omit && visited.insert(there)
            {
                pending.push(there)
            }
        }
    }
    visited
}
fn between(edges: &[Edge], start: Point, end: Point) -> Vec<Edge> {
    let from = reach(edges, start, false, None);
    let toward = reach(edges, end, true, None);
    edges
        .iter()
        .copied()
        .filter(|e| {
            from.contains(&e.start) && toward.contains(&e.end) && e.start != end && e.end != start
        })
        .collect()
}
fn order(edges: &[Edge], start: Point) -> Read<Vec<Point>> {
    let mut nodes = reach(edges, start, false, None);
    let mut result = Vec::new();
    while !nodes.is_empty() {
        let ready = nodes
            .iter()
            .find(|n| {
                !edges
                    .iter()
                    .any(|e| e.end == **n && nodes.contains(&e.start))
            })
            .copied()
            .ok_or("cyclic LD grid")?;
        nodes.remove(&ready);
        result.push(ready);
    }
    Ok(result)
}

struct Group {
    nodes: BTreeSet<Point>,
    path: BTreeSet<Edge>,
    outputs: Vec<usize>,
}
// Components share an internal node; the outer cut nodes are excluded.
fn merge(groups: &mut Vec<Group>, mut next: Group) {
    let mut i = 0;
    while i < groups.len() {
        if !groups[i].nodes.is_disjoint(&next.nodes) {
            let group = groups.swap_remove(i);
            next.nodes.extend(group.nodes);
            next.path.extend(group.path);
            next.outputs.extend(group.outputs);
        } else {
            i += 1
        }
    }
    groups.push(next);
}
enum Token {
    Data(usize, &'static str),
    Branch(&'static str),
}
struct Grid<'a> {
    cells: &'a [Cell],
    sites: Vec<Point>,
    node: Vec<Point>,
    out: Vec<Token>,
    limit: usize,
}
impl Grid<'_> {
    fn emit(&mut self, t: Token) -> Read<()> {
        if self.out.len() == self.limit {
            return Err("LD grid emits more operations than saved MIL".into());
        }
        self.out.push(t);
        Ok(())
    }
    fn site_key(&self, e: usize) -> Point {
        let (x, y) = self.sites[e];
        (y, x)
    }
    fn first(&self, set: &BTreeSet<Edge>) -> Read<Point> {
        set.iter()
            .map(|e| self.site_key(e.cell))
            .min()
            .ok_or_else(|| "empty LD contact path".into())
    }
    fn series(
        &mut self,
        path: &[Edge],
        start: Point,
        end: Point,
        load: bool,
        depth: usize,
    ) -> Read<()> {
        if depth > 128 || path.is_empty() {
            return Err("invalid LD contact path".into());
        }
        let cuts: Vec<_> = order(path, start)?
            .into_iter()
            .filter(|&node| {
                node == start
                    || node == end
                    || !reach(path, start, false, Some(node)).contains(&end)
            })
            .collect();
        for (index, pair) in cuts.windows(2).enumerate() {
            let (left, right) = (pair[0], pair[1]);
            let piece = between(path, left, right);
            let first = load && index == 0;
            if let [e] = piece.as_slice() {
                let logic = if matches!(self.cells[e.cell].op.as_str(), "INV" | "ME") {
                    ""
                } else if first {
                    "l"
                } else {
                    "a"
                };
                self.emit(Token::Data(e.cell, logic))?;
                continue;
            }
            let mut branches = Vec::new();
            for e in piece {
                let nodes = [e.start, e.end]
                    .into_iter()
                    .filter(|n| *n != left && *n != right)
                    .collect();
                merge(
                    &mut branches,
                    Group {
                        nodes,
                        path: BTreeSet::from([e]),
                        outputs: vec![],
                    },
                );
            }
            if branches.len() < 2 {
                return Err("unsupported bridged LD contact network".into());
            }
            branches.sort_by_key(|g| self.first(&g.path).unwrap());
            for (n, branch) in branches.into_iter().enumerate() {
                let edges: Vec<_> = branch.path.into_iter().collect();
                if n > 0 && edges.len() == 1 {
                    self.emit(Token::Data(edges[0].cell, "o"))?;
                } else {
                    self.series(&edges, left, right, true, depth + 1)?;
                    if n > 0 {
                        self.emit(Token::Branch("ORB"))?;
                    }
                }
            }
            if !first {
                self.emit(Token::Branch("ANB"))?;
            }
        }
        Ok(())
    }
    fn outputs(
        &mut self,
        path: &[Edge],
        outputs: &[usize],
        start: Point,
        depth: usize,
    ) -> Read<()> {
        if depth > 128 {
            return Err("LD output subtree too deep".into());
        }
        let ahead = reach(path, start, false, None);
        let mut groups = Vec::new();
        enum Item {
            Output(usize),
            Tree(Group),
        }
        let mut items = Vec::new();
        for &i in outputs {
            let terminal = self.node[i];
            if terminal == start {
                items.push((self.site_key(i), Item::Output(i)));
                continue;
            }
            if !ahead.contains(&terminal) {
                continue;
            }
            let edges = between(path, start, terminal);
            let nodes = edges
                .iter()
                .flat_map(|e| [e.start, e.end])
                .filter(|n| *n != start)
                .collect();
            merge(
                &mut groups,
                Group {
                    nodes,
                    path: edges.into_iter().collect(),
                    outputs: vec![i],
                },
            );
        }
        for g in groups {
            items.push((self.first(&g.path)?, Item::Tree(g)))
        }
        items.sort_by_key(|i| i.0);
        let last = items.len().saturating_sub(1);
        let mut modified = false;
        let mut saved = false;
        for (index, (_, item)) in items.into_iter().enumerate() {
            let branch = matches!(item, Item::Tree(_));
            if modified && start != RAIL {
                if branch && index < last {
                    self.emit(Token::Branch("MRD"))?;
                } else {
                    self.emit(Token::Branch("MPP"))?;
                    saved = false;
                }
            }
            if branch && index < last && !saved && start != RAIL {
                self.emit(Token::Branch("MPS"))?;
                saved = true
            }
            modified = branch;
            match item {
                Item::Output(i) => self.emit(Token::Data(i, ""))?,
                Item::Tree(g) => {
                    let path: Vec<_> = g.path.into_iter().collect();
                    let entry = order(&path, start)?
                        .into_iter()
                        .skip(1)
                        .find(|candidate| {
                            let remaining = reach(&path, start, false, Some(*candidate));
                            g.outputs.iter().all(|&i| {
                                self.node[i] == *candidate || !remaining.contains(&self.node[i])
                            })
                        })
                        .ok_or("no common entry on LD output path")?;
                    self.series(
                        &between(&path, start, entry),
                        start,
                        entry,
                        start == RAIL,
                        depth + 1,
                    )?;
                    self.outputs(&path, &g.outputs, entry, depth + 1)?;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn sites(
    ld: &Template,
    screen: &[Cell],
    code: &[(String, Step)],
) -> Read<BTreeMap<usize, String>> {
    let cb = fields(&ld.body, "cb")?;
    let fg = fields(req(&cb, "fg")?, "fg")?;
    let (w, h) = req(&fg, "dim")?
        .split_once('x')
        .ok_or("invalid LD grid dimensions")?;
    let (w, h) = (number(w)?, number(h)?);
    let mut wires = BTreeMap::new();
    let mut occupied = BTreeMap::<usize, BTreeSet<usize>>::new();
    let mut add_point = |p: Point| {
        occupied.entry(p.1).or_default().insert(p.0);
    };
    for value in items(fg.get("es").unwrap_or(&"[]"))? {
        let e = fields(value, "e")?;
        let p = point(req(&e, "pos")?)?;
        if p.0 >= w || p.1 >= h {
            return Err("cell outside LD grid".into());
        }
        add_point(p);
        if p.0 == 0 {
            wire(&mut wires, p, RAIL)
        }
        if req(&e, "s")? == "-" {
            wire(&mut wires, (p.0 + 1, p.1), p)
        }
    }
    for value in items(fg.get("vs").unwrap_or(&"[]"))? {
        let p = point(req(&fields(value, "v")?, "pos")?)?;
        if p.0 > w || p.1 == 0 || p.1 >= h {
            return Err("wire outside LD grid".into());
        }
        let prev = (p.0, p.1 - 1);
        add_point(p);
        add_point(prev);
        if p.0 == 0 {
            wire(&mut wires, p, RAIL)
        }
        wire(&mut wires, prev, p);
    }
    let node = |p| {
        let n = root(&wires, p);
        if n == root(&wires, RAIL) {
            RAIL
        } else {
            n
        }
    };
    let sites: Vec<_> = screen.iter().map(|c| point(&c.site)).collect::<Read<_>>()?;
    let mut edges = Vec::new();
    let mut outputs = Vec::new();
    for (i, c) in screen.iter().enumerate() {
        let (x, y) = sites[i];
        if c.category == "ct" {
            let end = occupied[&y].range((x + 1)..).next().copied().unwrap_or(w);
            edges.push(Edge {
                start: node((x, y)),
                end: node((end, y)),
                cell: i,
            });
        } else {
            outputs.push(i)
        }
    }
    let mut grid = Grid {
        cells: screen,
        node: sites.iter().copied().map(node).collect(),
        sites,
        out: vec![],
        limit: code.len(),
    };
    grid.outputs(&edges, &outputs, RAIL, 0)?;
    if grid.out.len() != code.len() {
        return Err("LD topology and MIL lengths differ".into());
    }
    let mut sites = BTreeMap::new();
    let mut used = BTreeSet::new();
    for (i, (token, (kind, step))) in grid.out.into_iter().zip(code).enumerate() {
        match token {
            Token::Data(cell, logic)
                if step.kind == "data"
                    && step.logic_type == logic
                    && matches_cell(&screen[cell], kind, step)
                    && used.insert(cell) =>
            {
                sites.insert(i, screen[cell].site.clone());
            }
            Token::Branch(op) if step.kind == "branch" && step.operation == op => {}
            _ => {
                return Err(format!(
                    "LD topology differs from compiled instruction {}",
                    i + 1
                ))
            }
        }
    }
    if used.len() != screen.len() {
        return Err("disconnected LD cells".into());
    }
    Ok(sites)
}

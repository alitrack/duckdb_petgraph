//! Private INTEGER graph construction. Publish only after the expected count is met.
use super::*;
use libduckdb_sys::*;
use std::sync::Mutex;

#[derive(Default)]
pub(super) struct Builder {
    graph: DiGraph<(), f64>,
    ids: HashMap<i32, NodeIndex>,
}
impl Builder {
    pub(super) fn reserve(&mut self, n: usize) {
        self.graph.reserve_edges(n)
    }
    pub(super) fn push(&mut self, a: i32, b: i32, w: f64) -> Result<(), String> {
        if !w.is_finite() {
            return Err("expected nonempty edge list with finite weights".into());
        }
        let g = &mut self.graph;
        let u = *self.ids.entry(a).or_insert_with(|| g.add_node(()));
        let v = *self.ids.entry(b).or_insert_with(|| g.add_node(()));
        g.add_edge(u, v, w);
        Ok(())
    }
    pub(super) fn publish(self, name: &str, directed: bool) -> Result<(), String> {
        let Self { graph, ids } = self;
        let rev = ids.iter().map(|(k, v)| (*v, *k)).collect();
        super::publish_graph(name, (graph, ids, rev), directed, None).map_err(|e| e.to_string())?;
        Ok(())
    }
}
struct Stage {
    name: String,
    directed: bool,
    expected: usize,
    failed: bool,
    builder: Builder,
}
#[derive(Default)]
struct Stages {
    next: i64,
    live: HashMap<i64, Stage>,
}
static STAGES: LazyLock<Mutex<Stages>> = LazyLock::new(Default::default);
const BEGIN: u8 = 0;
const APPEND: u8 = 1;
const FINISH: u8 = 2;
const ABORT: u8 = 3;

pub(super) fn register(reg: &impl Registrar) -> Result<(), ExtensionError> {
    use TypeId::{BigInt, Double, Integer, Varchar};
    let f = |name| {
        ScalarFunctionBuilder::new(name)
            .volatile()
            .returns(BigInt)
            .null_handling(NullHandling::SpecialNullHandling)
    };
    unsafe {
        reg.register_scalar(
            f("petgraph_begin_graph")
                .param(Varchar)
                .param(Integer)
                .param(BigInt)
                .function(call::<BEGIN>),
        )?;
        reg.register_scalar(
            f("petgraph_append_edge")
                .param(BigInt)
                .param(Integer)
                .param(Integer)
                .param(Double)
                .function(call::<APPEND>),
        )?;
        reg.register_scalar(
            f("petgraph_finish_graph")
                .param(BigInt)
                .function(call::<FINISH>),
        )?;
        reg.register_scalar(
            f("petgraph_abort_graph")
                .param(BigInt)
                .function(call::<ABORT>),
        )?;
    }
    Ok(())
}
unsafe extern "C" fn call<const OP: u8>(
    info: duckdb_function_info,
    input: duckdb_data_chunk,
    output: duckdb_vector,
) {
    let result = std::panic::catch_unwind(|| evaluate::<OP>(input, output));
    if let Err(msg) = result.unwrap_or_else(|_| Err("graph construction failed".into())) {
        let e = std::ffi::CString::new(msg).unwrap_or_default();
        duckdb_scalar_function_set_error(info, e.as_ptr());
    }
}
unsafe fn evaluate<const OP: u8>(
    input: duckdb_data_chunk,
    output: duckdb_vector,
) -> Result<(), String> {
    let args: Vec<_> = (0..duckdb_data_chunk_get_column_count(input))
        .map(|i| VectorReader::new(input, i as usize))
        .collect();
    let out = duckdb_vector_get_data(output).cast::<i64>();
    let n = args[0].row_count();
    if OP == APPEND {
        // One lock per input chunk. No registry lock while reading or adding edges.
        let mut stages = lock();
        let mut row = 0;
        while row < n {
            if !args[0].is_valid(row) {
                return Err("NULL build handle".into());
            }
            let id = args[0].read_i64(row);
            let stage = stages.live.get_mut(&id).ok_or("unknown build handle")?;
            if stage.failed {
                return Err("failed build, abort and restart".into());
            }
            stage.failed = true;
            while row < n && args[0].is_valid(row) && args[0].read_i64(row) == id {
                if args[1..].iter().any(|a| !a.is_valid(row)) {
                    return Err("NULL edge field".into());
                }
                if stage.builder.graph.edge_count() >= stage.expected {
                    return Err("edge count exceeds expected".into());
                }
                stage.builder.push(
                    args[1].read_i32(row),
                    args[2].read_i32(row),
                    args[3].read_f64(row),
                )?;
                row += 1;
            }
            stage.failed = false;
        }
        drop(stages);
        // No output is valid until every append in this chunk has succeeded.
        for row in 0..n {
            *out.add(row) = 1;
        }
        return Ok(());
    }
    for row in 0..n {
        if args.iter().any(|a| !a.is_valid(row)) {
            return Err("NULL build parameter".into());
        }
        *out.add(row) = if OP == BEGIN {
            let name = args[0].read_str(row);
            let direction = args[1].read_i32(row);
            let count = args[2].read_i64(row);
            if name.trim().is_empty()
                || name.contains('\0')
                || !matches!(direction, 0 | 1)
                || !(1..=i64::from(i32::MAX)).contains(&count)
            {
                return Err(
                    "expected nonempty name, directed 0 or 1, positive INTEGER edge count".into(),
                );
            }
            let mut stages = lock();
            let id = stages
                .next
                .checked_add(1)
                .ok_or("build handles exhausted")?;
            stages.next = id;
            stages.live.insert(
                id,
                Stage {
                    name: name.to_owned(),
                    directed: direction == 1,
                    expected: count as usize,
                    failed: false,
                    builder: Builder::default(),
                },
            );
            id
        } else {
            let removed = lock().live.remove(&args[0].read_i64(row));
            if OP == ABORT {
                i64::from(removed.is_some())
            } else {
                let stage = removed.ok_or("unknown build handle")?;
                if stage.failed {
                    return Err("failed build cannot be published".into());
                }
                if stage.builder.graph.edge_count() != stage.expected {
                    return Err("edge count mismatch".into());
                }
                stage.builder.publish(&stage.name, stage.directed)?;
                stage.expected as i64
            }
        };
    }
    Ok(())
}
// Append marks its stage failed before mutation and clears it only on success.
// A caught panic leaves that handle unusable but other handles can still progress.
fn lock() -> std::sync::MutexGuard<'static, Stages> {
    STAGES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
struct Pending {
    rows: Vec<(i64, String, i32, i32, i32)>,
    offset: usize,
}
pub(super) fn pending() -> Result<TableFunctionBuilder, ExtensionError> {
    TableFunctionBuilder::new("petgraph_pending_graphs")
        .with_state::<Pending, _>(|bind| {
            use TypeId::*;
            for (name, ty) in [
                ("handle", BigInt),
                ("name", Varchar),
                ("expected_edges", Integer),
                ("added_edges", Integer),
                ("failed", Integer),
            ] {
                bind.add_result_column(name, ty);
            }
            let mut rows: Vec<_> = lock()
                .live
                .iter()
                .map(|(&id, s)| {
                    (
                        id,
                        s.name.clone(),
                        s.expected as i32,
                        s.builder.graph.edge_count() as i32,
                        i32::from(s.failed),
                    )
                })
                .collect();
            rows.sort_unstable_by_key(|row| row.0);
            Ok(Pending { rows, offset: 0 })
        })
        .scan(|state, chunk| {
            let raw = chunk.as_raw();
            let n = (state.rows.len() - state.offset).min(2048);
            unsafe {
                for (i, (id, name, expected, added, failed)) in state.rows
                    [state.offset..state.offset + n]
                    .iter()
                    .enumerate()
                {
                    *duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, 0))
                        .cast::<i64>()
                        .add(i) = *id;
                    duckdb_vector_assign_string_element_len(
                        duckdb_data_chunk_get_vector(raw, 1),
                        i as _,
                        name.as_ptr().cast(),
                        name.len() as _,
                    );
                    for (col, value) in [(2, *expected), (3, *added), (4, *failed)] {
                        *duckdb_vector_get_data(duckdb_data_chunk_get_vector(raw, col))
                            .cast::<i32>()
                            .add(i) = value;
                    }
                }
                duckdb_data_chunk_set_size(raw, n as _);
            }
            state.offset += n;
            Ok(())
        })
        .build()
}

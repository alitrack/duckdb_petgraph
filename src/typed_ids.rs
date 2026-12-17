//! Per-row, one-based dictionaries keep the integer graph kernels unchanged.
use super::source::Task;
use libduckdb_sys::*;
use quack_rs::prelude::*;

const ENCODE: u8 = 0;
const RANK: u8 = 1;
const DIST: u8 = 2;
const CACHE: u8 = 3;
const CSR: u8 = 4;
#[path = "named_ids.rs"]
mod named;
pub(super) use named::Dictionary;

fn edge_type(id: TypeId) -> LogicalType {
    LogicalType::list_from_logical(&LogicalType::struct_type(&[
        ("src", id),
        ("dst", id),
        ("weight", TypeId::Double),
    ]))
}

pub(super) fn register(reg: &impl Registrar) -> Result<(), ExtensionError> {
    register_type::<false>(reg, "bigint")?;
    register_type::<true>(reg, "varchar")
}
fn register_type<const TEXT: bool>(
    reg: &impl Registrar,
    suffix: &str,
) -> Result<(), ExtensionError> {
    use TypeId::{BigInt, Double, Integer, Varchar};
    let id = if TEXT { Varchar } else { BigInt };
    let builder = |name: String| {
        ScalarFunctionBuilder::new(&name)
            .param_logical(edge_type(id))
            .null_handling(NullHandling::SpecialNullHandling)
    };
    let output = |metric| {
        LogicalType::list_from_logical(&LogicalType::struct_type(&[("node", id), (metric, Double)]))
    };
    unsafe {
        reg.register_scalar(
            builder(format!("petgraph_encode_{suffix}"))
                .returns_logical(LogicalType::struct_type_from_logical(&[
                    ("nodes", LogicalType::list(id)),
                    ("edges", edge_type(Integer)),
                ]))
                .function(callback::<TEXT, ENCODE>),
        )?;
        reg.register_scalar(
            builder(format!("petgraph_pagerank_{suffix}_list"))
                .param(Double)
                .param(Integer)
                .returns_logical(output("score"))
                .function(callback::<TEXT, RANK>),
        )?;
        reg.register_scalar(
            builder(format!("petgraph_dijkstra_{suffix}_list"))
                .param(id)
                .returns_logical(output("distance"))
                .function(callback::<TEXT, DIST>),
        )?;
    }
    unsafe {
        reg.register_scalar(
            builder(format!("petgraph_cache_csr_{suffix}"))
                .param(Varchar)
                .param(Integer)
                .returns(Integer)
                .volatile()
                .function(callback::<TEXT, CSR>),
        )?;
        reg.register_scalar(
            builder(format!("petgraph_cache_{suffix}"))
                .param(Varchar)
                .param(Integer)
                .returns(Integer)
                .volatile()
                .function(callback::<TEXT, CACHE>),
        )?;
    }
    named::register::<TEXT>(reg, suffix, id)
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key<'a> {
    Number(i64),
    Text(&'a str),
}
impl Key<'_> {
    // TEXT is fixed by registration. The strings borrow the flattened input chunk.
    unsafe fn read<const TEXT: bool>(v: &VectorReader, i: usize) -> Key<'_> {
        if TEXT {
            Key::Text(v.read_str(i))
        } else {
            Key::Number(v.read_i64(i))
        }
    }
    unsafe fn write(self, v: duckdb_vector, i: usize) {
        match self {
            Key::Number(n) => *duckdb_vector_get_data(v).cast::<i64>().add(i) = n,
            Key::Text(s) => duckdb_vector_assign_string_element_len(
                v,
                i as u64,
                s.as_ptr().cast(),
                s.len() as u64,
            ),
        }
    }
}
unsafe extern "C" fn callback<const TEXT: bool, const OP: u8>(
    info: duckdb_function_info,
    input: duckdb_data_chunk,
    output: duckdb_vector,
) {
    let result = std::panic::catch_unwind(|| evaluate::<TEXT, OP>(input, output));
    if let Err(message) = result.unwrap_or_else(|_| Err("node encoding failed".into())) {
        let error = std::ffi::CString::new(message).unwrap_or_default();
        duckdb_scalar_function_set_error(info, error.as_ptr());
    }
}
unsafe fn entry(list: duckdb_vector, row: usize, start: usize, end: usize) {
    *duckdb_vector_get_data(list)
        .cast::<duckdb_list_entry>()
        .add(row) = duckdb_list_entry {
        offset: start as u64,
        length: (end - start) as u64,
    };
}
unsafe fn resize(list: duckdb_vector, size: usize) -> Result<duckdb_vector, String> {
    if duckdb_list_vector_reserve(list, size as u64) != duckdb_state_DuckDBSuccess
        || duckdb_list_vector_set_size(list, size as u64) != duckdb_state_DuckDBSuccess
    {
        return Err("cannot allocate typed graph output".into());
    }
    Ok(duckdb_list_vector_get_child(list))
}
unsafe fn evaluate<const TEXT: bool, const OP: u8>(
    input: duckdb_data_chunk,
    output: duckdb_vector,
) -> Result<(), String> {
    let lists = duckdb_data_chunk_get_vector(input, 0);
    let valid = VectorReader::new(input, 0);
    let len = duckdb_list_vector_get_size(lists) as usize;
    let child = duckdb_list_vector_get_child(lists);
    let rows = VectorReader::from_vector(child, len);
    let field = |i| VectorReader::from_vector(duckdb_struct_vector_get_child(child, i), len);
    let (src, dst, w) = (field(0), field(1), field(2));
    let args: Vec<_> = (1..duckdb_data_chunk_get_column_count(input))
        .map(|i| VectorReader::new(input, i as usize))
        .collect();
    let mut nodes = Vec::new();
    let mut encoded = Vec::new();
    let mut results = Vec::new();
    for row in 0..valid.row_count() {
        if args.iter().any(|a| !a.is_valid(row)) {
            return Err("NULL graph parameter".into());
        }
        let range = if valid.is_valid(row) {
            let e = &*duckdb_vector_get_data(lists)
                .cast::<duckdb_list_entry>()
                .add(row);
            let end = e
                .offset
                .checked_add(e.length)
                .filter(|&i| i <= len as u64)
                .ok_or("invalid edge list")?;
            e.offset as usize..end as usize
        } else {
            0..0
        };
        let mut keys = Vec::new();
        for i in range.clone() {
            if !rows.is_valid(i) || !src.is_valid(i) || !dst.is_valid(i) || !w.is_valid(i) {
                return Err("NULL edge field".into());
            }
            keys.push(Key::read::<TEXT>(&src, i));
            keys.push(Key::read::<TEXT>(&dst, i));
        }
        keys.sort_unstable();
        keys.dedup();
        if OP == CSR {
            // Release duplicate key slots before allocating encoded edges.
            keys.shrink_to_fit();
        }
        i32::try_from(keys.len()).map_err(|_| "too many distinct nodes")?;
        let index = |k| {
            keys.binary_search(&k)
                .map(|i| (i + 1) as i32)
                .map_err(|_| "node not in graph")
        };
        let mut edges = Vec::with_capacity(range.len());
        for i in range {
            edges.push((
                index(Key::read::<TEXT>(&src, i))?,
                index(Key::read::<TEXT>(&dst, i))?,
                w.read_f64(i),
            ));
        }
        if matches!(OP, CACHE | CSR) {
            let name = args[0].read_str(row);
            let directed = args[1].read_i32(row);
            if name.trim().is_empty() || name.contains('\0') || !matches!(directed, 0 | 1) {
                return Err("expected nonempty graph name and directed = 0 or 1".into());
            }
            if edges.is_empty() || edges.iter().any(|e| !e.2.is_finite()) {
                return Err("expected nonempty edge list with finite weights".into());
            }
            let count = i32::try_from(edges.len()).map_err(|_| "too many edges")?;
            let dictionary = Dictionary::owned::<TEXT>(&keys)?;
            if OP == CSR {
                super::cache::publish_csr(
                    name,
                    edges.iter().copied().map(Ok),
                    directed == 1,
                    Some(std::sync::Arc::new(dictionary)),
                )?;
            } else {
                super::cache_with_ids(
                    name,
                    &edges,
                    directed == 1,
                    Some(std::sync::Arc::new(dictionary)),
                )
                .map_err(|e| e.to_string())?;
            }
            *duckdb_vector_get_data(output).cast::<i32>().add(row) = count;
        } else if OP == ENCODE {
            let (a, b) = (nodes.len(), encoded.len());
            nodes.extend(keys);
            encoded.extend(edges);
            entry(
                duckdb_struct_vector_get_child(output, 0),
                row,
                a,
                nodes.len(),
            );
            entry(
                duckdb_struct_vector_get_child(output, 1),
                row,
                b,
                encoded.len(),
            );
        } else {
            let start = results.len();
            if !edges.is_empty() {
                let (g, ids, rev) = super::build_digraph(&edges);
                let scores = if OP == RANK {
                    super::pagerank::scores(&g, &rev, args[0].read_f64(row), args[1].read_i32(row))?
                } else {
                    if !super::valid_path_weights(&g) {
                        return Err(super::PATH_WEIGHT_ERROR.into());
                    }
                    Task::Distance.calculate(
                        &g,
                        &ids,
                        &rev,
                        index(Key::read::<TEXT>(&args[0], row))?,
                        None,
                    )?
                };
                results.extend(scores.into_iter().map(|(i, s)| (keys[i as usize - 1], s)));
            }
            entry(output, row, start, results.len());
        }
    }
    if matches!(OP, CACHE | CSR) {
        return Ok(());
    }
    if OP == ENCODE {
        let ids = resize(duckdb_struct_vector_get_child(output, 0), nodes.len())?;
        for (i, k) in nodes.into_iter().enumerate() {
            k.write(ids, i)
        }
        let triples = resize(duckdb_struct_vector_get_child(output, 1), encoded.len())?;
        let data = |j| duckdb_vector_get_data(duckdb_struct_vector_get_child(triples, j));
        let (a, b, w) = (
            data(0).cast::<i32>(),
            data(1).cast::<i32>(),
            data(2).cast::<f64>(),
        );
        for (i, (u, v, c)) in encoded.into_iter().enumerate() {
            *a.add(i) = u;
            *b.add(i) = v;
            *w.add(i) = c;
        }
    } else {
        let pairs = resize(output, results.len())?;
        let ids = duckdb_struct_vector_get_child(pairs, 0);
        let values = duckdb_vector_get_data(duckdb_struct_vector_get_child(pairs, 1)).cast::<f64>();
        for (i, (k, s)) in results.into_iter().enumerate() {
            k.write(ids, i);
            *values.add(i) = s;
        }
    }
    Ok(())
}

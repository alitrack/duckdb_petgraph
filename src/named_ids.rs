//! One registry read pins both graph and dictionary until all strings have been copied.
use super::super::{
    community, edge_lists, grouped, pagerank, source, CachedGraph, StoredGraph, GRAPH_REGISTRY,
    PATH_WEIGHT_ERROR,
};
use super::*;

pub(in super::super) enum Dictionary {
    Numbers(Vec<i64>),
    Strings(Vec<String>),
}
impl Dictionary {
    pub(super) fn owned<const TEXT: bool>(keys: &[Key<'_>]) -> Result<Self, String> {
        if TEXT {
            Ok(Self::Strings(
                keys.iter()
                    .map(|k| match k {
                        Key::Text(s) => Ok((*s).to_owned()),
                        _ => Err("invalid string ID"),
                    })
                    .collect::<Result<_, _>>()?,
            ))
        } else {
            Ok(Self::Numbers(
                keys.iter()
                    .map(|k| match k {
                        Key::Number(n) => Ok(*n),
                        _ => Err("invalid numeric ID"),
                    })
                    .collect::<Result<_, _>>()?,
            ))
        }
    }
    fn key(&self, id: i32) -> Key<'_> {
        let i = id as usize - 1;
        match self {
            Self::Numbers(v) => Key::Number(v[i]),
            Self::Strings(v) => Key::Text(&v[i]),
        }
    }
    fn lookup(&self, key: Key<'_>) -> Result<i32, String> {
        match (self, key) {
            (Self::Numbers(v), Key::Number(n)) => v.binary_search(&n),
            (Self::Strings(v), Key::Text(s)) => v.binary_search_by(|x| x.as_str().cmp(s)),
            _ => return Err("ID type mismatch".into()),
        }
        .map(|i| (i + 1) as i32)
        .map_err(|_| "node not in graph".into())
    }
}
const EDGES: u8 = 4;
const SCC: u8 = 5;
const LOUVAIN: u8 = 6;
const CONNECTED: u8 = 7;

pub(super) fn register<const TEXT: bool>(
    reg: &impl Registrar,
    suffix: &str,
    id: TypeId,
) -> Result<(), ExtensionError> {
    use TypeId::{Double, Integer, Varchar};
    let builder = |op| {
        ScalarFunctionBuilder::new(&format!("petgraph_{op}_{suffix}"))
            .param(Varchar)
            .volatile()
            .null_handling(NullHandling::SpecialNullHandling)
    };
    let output = |metric, ty| {
        LogicalType::list_from_logical(&LogicalType::struct_type(&[("node", id), (metric, ty)]))
    };
    unsafe {
        reg.register_scalar(
            builder("edges")
                .returns_logical(edge_type(id))
                .function(read::<TEXT, EDGES>),
        )?;
        reg.register_scalar(
            builder("pagerank")
                .param(Double)
                .param(Integer)
                .returns_logical(output("score", Double))
                .function(read::<TEXT, RANK>),
        )?;
        reg.register_scalar(
            builder("dijkstra")
                .param(id)
                .returns_logical(output("distance", Double))
                .function(read::<TEXT, DIST>),
        )?;
        reg.register_scalar(
            builder("scc")
                .returns_logical(output("scc_id", Integer))
                .function(read::<TEXT, SCC>),
        )?;
        reg.register_scalar(
            builder("louvain")
                .returns_logical(output("community_id", Integer))
                .function(read::<TEXT, LOUVAIN>),
        )?;
        reg.register_scalar(
            builder("connected_components")
                .returns_logical(output("component_id", Integer))
                .function(read::<TEXT, CONNECTED>),
        )?;
    }
    Ok(())
}
unsafe extern "C" fn read<const TEXT: bool, const OP: u8>(
    info: duckdb_function_info,
    input: duckdb_data_chunk,
    output: duckdb_vector,
) {
    let result = std::panic::catch_unwind(|| query::<TEXT, OP>(input, output));
    if let Err(msg) = result.unwrap_or_else(|_| Err("typed graph query failed".into())) {
        let error = std::ffi::CString::new(msg).unwrap_or_default();
        duckdb_scalar_function_set_error(info, error.as_ptr());
    }
}
fn snapshot<const TEXT: bool>(name: &str) -> Result<StoredGraph, String> {
    let key = name.strip_prefix('@').ok_or("expected @graph name")?;
    let item = GRAPH_REGISTRY
        .read()
        .map_err(|e| e.to_string())?
        .get(key)
        .cloned()
        .ok_or_else(|| format!("graph '{name}' not found"))?;
    match (TEXT, item.dictionary.as_deref()) {
        (true, Some(Dictionary::Strings(_))) | (false, Some(Dictionary::Numbers(_))) => Ok(item),
        _ => Err("graph ID type mismatch".into()),
    }
}
unsafe fn query<const TEXT: bool, const OP: u8>(
    input: duckdb_data_chunk,
    output: duckdb_vector,
) -> Result<(), String> {
    let args: Vec<_> = (0..duckdb_data_chunk_get_column_count(input))
        .map(|i| VectorReader::new(input, i as usize))
        .collect();
    let mut graphs = Vec::new();
    for row in 0..args[0].row_count() {
        if args.iter().any(|a| !a.is_valid(row)) {
            return Err("NULL graph parameter".into());
        }
        graphs.push(snapshot::<TEXT>(args[0].read_str(row))?);
    }
    let mut triples = Vec::new();
    let mut labels = Vec::new();
    let mut scores = Vec::new();
    let mut offset = 0;
    for (row, item) in graphs.iter().enumerate() {
        let dict = item.dictionary.as_deref().ok_or("missing ID dictionary")?;
        let node = |i| dict.key(i);
        let source_id = || dict.lookup(Key::read::<TEXT>(&args[1], row));
        match &item.graph {
            CachedGraph::Directed {
                graph: g,
                id_to_ni: ids,
                ni_to_id: rev,
                valid_path_weights,
                ..
            } => match OP {
                EDGES => triples.extend(
                    g.raw_edges()
                        .iter()
                        .map(|e| (node(rev[&e.source()]), node(rev[&e.target()]), e.weight)),
                ),
                RANK | DIST => {
                    let data = if OP == RANK {
                        pagerank::scores(g, rev, args[1].read_f64(row), args[2].read_i32(row))?
                    } else {
                        if !valid_path_weights {
                            return Err(PATH_WEIGHT_ERROR.into());
                        }
                        source::distances(g.as_ref(), ids[&source_id()?], rev)?
                    };
                    scores.extend(data.into_iter().map(|(i, x)| (node(i), x)));
                }
                SCC | LOUVAIN => {
                    let data = if OP == SCC {
                        edge_lists::components(g, rev)
                    } else {
                        community::communities(g, rev)?
                    };
                    labels.extend(data.into_iter().map(|(i, x)| (node(i), x)));
                }
                _ => return Err("expected undirected graph".into()),
            },
            CachedGraph::Undirected {
                graph: g,
                id_to_ni: ids,
                ni_to_id: rev,
                ..
            } => match OP {
                EDGES => triples.extend(
                    g.raw_edges()
                        .iter()
                        .map(|e| (node(rev[&e.source()]), node(rev[&e.target()]), e.weight)),
                ),
                DIST => {
                    if g.raw_edges().iter().any(|e| e.weight < 0.) {
                        return Err(PATH_WEIGHT_ERROR.into());
                    }
                    scores.extend(
                        source::distances(g.as_ref(), ids[&source_id()?], rev)?
                            .into_iter()
                            .map(|(i, x)| (node(i), x)),
                    );
                }
                CONNECTED => labels.extend(
                    grouped::connected_components(g, rev)
                        .map_err(|e| e.to_string())?
                        .into_iter()
                        .map(|(i, x)| (node(i), x)),
                ),
                _ => return Err("expected directed graph".into()),
            },
        }
        let end = triples.len() + labels.len() + scores.len();
        entry(output, row, offset, end);
        offset = end;
    }
    let child = resize(output, offset)?;
    let a = duckdb_struct_vector_get_child(child, 0);
    let b = duckdb_struct_vector_get_child(child, 1);
    if OP == EDGES {
        let w = duckdb_vector_get_data(duckdb_struct_vector_get_child(child, 2)).cast::<f64>();
        for (i, (src, dst, weight)) in triples.into_iter().enumerate() {
            src.write(a, i);
            dst.write(b, i);
            *w.add(i) = weight;
        }
    } else if OP == RANK || OP == DIST {
        let values = duckdb_vector_get_data(b).cast::<f64>();
        for (i, (k, x)) in scores.into_iter().enumerate() {
            k.write(a, i);
            *values.add(i) = x;
        }
    } else {
        let values = duckdb_vector_get_data(b).cast::<i32>();
        for (i, (k, x)) in labels.into_iter().enumerate() {
            k.write(a, i);
            *values.add(i) = x;
        }
    }
    Ok(())
}

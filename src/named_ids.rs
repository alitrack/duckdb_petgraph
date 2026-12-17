//! One registry read pins both graph and dictionary until all strings have been copied.
use super::super::routes::{assignment, location, median, service};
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
const POINT: u8 = 51;
const MULTI: u8 = 8;
const OD: u8 = 9;
const MEDIAN: u8 = 17;
const WMEDIAN: u8 = 18;
const CENTER: u8 = 19;
const WCENTER: u8 = 20;
const MED_EX: u8 = 21;
const WMED_EX: u8 = 22;
const CTR_EX: u8 = 23;
const WCTR_EX: u8 = 24;
const COV_EX: u8 = 25;
const WCOV_EX: u8 = 26;
fn facility(op: u8) -> Option<median::Mode> {
    Some(match op {
        MEDIAN | WMEDIAN => median::Mode::Median,
        CENTER | WCENTER => median::Mode::Center,
        MED_EX | WMED_EX => median::Mode::MedianExact,
        CTR_EX | WCTR_EX => median::Mode::CenterExact,
        COV_EX | WCOV_EX => median::Mode::CoverageExact,
        _ => return None,
    })
}

const PAIR: u8 = 39;
const MSTART: u8 = 43;
const DIVERSE: u8 = 47;
const PAIR_WITHIN: u8 = 40;
const MSTART_WITHIN: u8 = 44;
const DIVERSE_WITHIN: u8 = 48;
const RPAIR: u8 = 41;
const RMSTART: u8 = 45;
const RDIVERSE: u8 = 49;
const RPAIR_WITHIN: u8 = 42;
const RMSTART_WITHIN: u8 = 46;
const RDIVERSE_WITHIN: u8 = 50;
const N1: u8 = 37;
const N1_WITHIN: u8 = 38;
const LOCAL: u8 = 35;
const LOCAL_WITHIN: u8 = 36;
const ROBUST: u8 = 33;
const ROBUST_WITHIN: u8 = 34;
fn assignment_mode(op: u8) -> assignment::Mode {
    match op {
        PAIR | PAIR_WITHIN => assignment::Mode::Pair,
        MSTART | MSTART_WITHIN => assignment::Mode::Multi,
        DIVERSE | DIVERSE_WITHIN => assignment::Mode::Diverse,
        RPAIR | RPAIR_WITHIN => assignment::Mode::RobustPair,
        RMSTART | RMSTART_WITHIN => assignment::Mode::RobustMulti,
        RDIVERSE | RDIVERSE_WITHIN => assignment::Mode::RobustDiverse,
        N1 | N1_WITHIN => assignment::Mode::RobustLocal,
        LOCAL | LOCAL_WITHIN => assignment::Mode::Local,
        ROBUST | ROBUST_WITHIN => assignment::Mode::Robust,
        CAP | CAP_WITHIN => assignment::Mode::Select,
        _ => assignment::Mode::Fixed,
    }
}
const CAP: u8 = 29;
const OUTAGE: u8 = 31;
const OUTAGE_WITHIN: u8 = 32;
const CAP_WITHIN: u8 = 30;
const ASSIGN: u8 = 27;
const ASSIGN_WITHIN: u8 = 28;
const LOCATE: u8 = 15;
const WEIGHTED: u8 = 16;
const COVER: u8 = 13;
const IMPACT: u8 = 14;
const TOP: u8 = 11;
const BOUNDED_TOP: u8 = 12;
const WITHIN: u8 = 10;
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
    let ranked = |name| {
        builder(name)
            .param_logical(LogicalType::list(id))
            .param(Integer)
    };
    let ranked_output = || {
        LogicalType::list_from_logical(&LogicalType::struct_type(&[
            ("node", id),
            ("rank", Integer),
            ("source", id),
            ("distance", Double),
        ]))
    };
    let assignment_fn = |name, bounded, mode| {
        let mut f = builder(name);
        for _ in 0..2 {
            f = f
                .param_logical(LogicalType::list(id))
                .param_logical(LogicalType::list(TypeId::BigInt));
        }
        if mode != assignment::Mode::Fixed {
            f = f
                .param(Integer)
                .param_logical(LogicalType::list(id))
                .param_logical(LogicalType::list(TypeId::BigInt));
        }
        if bounded {
            f = f.param(Double)
        }
        f.returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
            &assignment::columns(id, mode),
        )))
    };
    unsafe {
        reg.register_scalar(
            assignment_fn("min_cost_assignment", false, assignment::Mode::Fixed)
                .function(read::<TEXT, ASSIGN>),
        )?;
        reg.register_scalar(
            assignment_fn("min_cost_assignment_within", true, assignment::Mode::Fixed)
                .function(read::<TEXT, ASSIGN_WITHIN>),
        )?;
    }
    unsafe {
        reg.register_scalar(
            assignment_fn(
                "capacitated_p_median_exact",
                false,
                assignment::Mode::Select,
            )
            .function(read::<TEXT, CAP>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "capacitated_p_median_within_exact",
                true,
                assignment::Mode::Select,
            )
            .function(read::<TEXT, CAP_WITHIN>),
        )?;
        reg.register_scalar(
            assignment_fn("capacitated_p_median", false, assignment::Mode::Local)
                .function(read::<TEXT, LOCAL>),
        )?;
        reg.register_scalar(
            assignment_fn("capacitated_p_median_within", true, assignment::Mode::Local)
                .function(read::<TEXT, LOCAL_WITHIN>),
        )?;
        reg.register_scalar(
            assignment_fn("robust_p_median_exact", false, assignment::Mode::Robust)
                .function(read::<TEXT, ROBUST>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "robust_p_median_within_exact",
                true,
                assignment::Mode::Robust,
            )
            .function(read::<TEXT, ROBUST_WITHIN>),
        )?;
        reg.register_scalar(
            assignment_fn("robust_p_median", false, assignment::Mode::RobustLocal)
                .function(read::<TEXT, N1>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "robust_p_median_within",
                true,
                assignment::Mode::RobustLocal,
            )
            .function(read::<TEXT, N1_WITHIN>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "capacitated_p_median_diverse",
                false,
                assignment::Mode::Diverse,
            )
            .function(read::<TEXT, DIVERSE>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "capacitated_p_median_within_diverse",
                true,
                assignment::Mode::Diverse,
            )
            .function(read::<TEXT, DIVERSE_WITHIN>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "robust_p_median_diverse",
                false,
                assignment::Mode::RobustDiverse,
            )
            .function(read::<TEXT, RDIVERSE>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "robust_p_median_within_diverse",
                true,
                assignment::Mode::RobustDiverse,
            )
            .function(read::<TEXT, RDIVERSE_WITHIN>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "capacitated_p_median_multistart",
                false,
                assignment::Mode::Multi,
            )
            .function(read::<TEXT, MSTART>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "capacitated_p_median_within_multistart",
                true,
                assignment::Mode::Multi,
            )
            .function(read::<TEXT, MSTART_WITHIN>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "robust_p_median_multistart",
                false,
                assignment::Mode::RobustMulti,
            )
            .function(read::<TEXT, RMSTART>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "robust_p_median_within_multistart",
                true,
                assignment::Mode::RobustMulti,
            )
            .function(read::<TEXT, RMSTART_WITHIN>),
        )?;
        reg.register_scalar(
            assignment_fn("capacitated_p_median_2swap", false, assignment::Mode::Pair)
                .function(read::<TEXT, PAIR>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "capacitated_p_median_within_2swap",
                true,
                assignment::Mode::Pair,
            )
            .function(read::<TEXT, PAIR_WITHIN>),
        )?;
        reg.register_scalar(
            assignment_fn("robust_p_median_2swap", false, assignment::Mode::RobustPair)
                .function(read::<TEXT, RPAIR>),
        )?;
        reg.register_scalar(
            assignment_fn(
                "robust_p_median_within_2swap",
                true,
                assignment::Mode::RobustPair,
            )
            .function(read::<TEXT, RPAIR_WITHIN>),
        )?;
    }
    for bounded in [false, true] {
        let mut f = builder(if bounded {
            "capacitated_failure_impact_within"
        } else {
            "capacitated_failure_impact"
        });
        for _ in 0..2 {
            f = f
                .param_logical(LogicalType::list(id))
                .param_logical(LogicalType::list(TypeId::BigInt));
        }
        if bounded {
            f = f.param(Double)
        }
        let f = f.returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
            &assignment::outage::columns(id),
        )));
        unsafe {
            reg.register_scalar(if bounded {
                f.function(read::<TEXT, OUTAGE_WITHIN>)
            } else {
                f.function(read::<TEXT, OUTAGE>)
            })?;
        }
    }
    let median_fn = |name, weighted, mode: median::Mode| {
        let mut f = builder(name)
            .param_logical(LogicalType::list(id))
            .param_logical(LogicalType::list(id))
            .param(Integer);
        if mode.coverage() {
            f = f.param(Double);
        }
        if weighted {
            f = f
                .param_logical(LogicalType::list(id))
                .param_logical(LogicalType::list(Double));
        }
        f.returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
            &mode.columns(id),
        )))
    };
    unsafe {
        reg.register_scalar(
            median_fn("p_median", false, median::Mode::Median).function(read::<TEXT, MEDIAN>),
        )?;
        reg.register_scalar(
            median_fn("p_median_weighted", true, median::Mode::Median)
                .function(read::<TEXT, WMEDIAN>),
        )?;
        reg.register_scalar(
            median_fn("p_center", false, median::Mode::Center).function(read::<TEXT, CENTER>),
        )?;
        reg.register_scalar(
            median_fn("p_center_weighted", true, median::Mode::Center)
                .function(read::<TEXT, WCENTER>),
        )?;
        reg.register_scalar(
            median_fn("p_median_exact", false, median::Mode::MedianExact)
                .function(read::<TEXT, MED_EX>),
        )?;
        reg.register_scalar(
            median_fn("p_median_weighted_exact", true, median::Mode::MedianExact)
                .function(read::<TEXT, WMED_EX>),
        )?;
        reg.register_scalar(
            median_fn("p_center_exact", false, median::Mode::CenterExact)
                .function(read::<TEXT, CTR_EX>),
        )?;
        reg.register_scalar(
            median_fn("p_center_weighted_exact", true, median::Mode::CenterExact)
                .function(read::<TEXT, WCTR_EX>),
        )?;
        reg.register_scalar(
            median_fn("max_coverage_exact", false, median::Mode::CoverageExact)
                .function(read::<TEXT, COV_EX>),
        )?;
        reg.register_scalar(
            median_fn(
                "max_coverage_weighted_exact",
                true,
                median::Mode::CoverageExact,
            )
            .function(read::<TEXT, WCOV_EX>),
        )?;
    }
    let locate_fn = |name, weighted| {
        let mut f = builder(name)
            .param_logical(LogicalType::list(id))
            .param_logical(LogicalType::list(id))
            .param(Integer)
            .param(Double);
        if weighted {
            f = f
                .param_logical(LogicalType::list(id))
                .param_logical(LogicalType::list(Double));
        }
        f.returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
            &location::columns(id),
        )))
    };
    unsafe {
        reg.register_scalar(locate_fn("max_coverage", false).function(read::<TEXT, LOCATE>))?;
        reg.register_scalar(
            locate_fn("max_coverage_weighted", true).function(read::<TEXT, WEIGHTED>),
        )?;
    }
    let service_fn = |name, impact| {
        builder(name)
            .param_logical(LogicalType::list(id))
            .param(Double)
            .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                &service::columns(impact, id),
            )))
    };
    unsafe {
        reg.register_scalar(service_fn("service_coverage", false).function(read::<TEXT, COVER>))?;
        reg.register_scalar(
            service_fn("service_failure_impact", true).function(read::<TEXT, IMPACT>),
        )?;
    }
    unsafe {
        reg.register_scalar(
            ranked("k_nearest_sources")
                .returns_logical(ranked_output())
                .function(read::<TEXT, TOP>),
        )?;
        reg.register_scalar(
            ranked("k_nearest_sources_within")
                .param(Double)
                .returns_logical(ranked_output())
                .function(read::<TEXT, BOUNDED_TOP>),
        )?;
        reg.register_scalar(
            builder("multi_source_dijkstra")
                .param_logical(LogicalType::list(id))
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[("node", id), ("nearest_source", id), ("distance", Double)],
                )))
                .function(read::<TEXT, MULTI>),
        )?;
        reg.register_scalar(
            builder("od_distances")
                .param_logical(LogicalType::list(id))
                .param_logical(LogicalType::list(id))
                .returns_logical(LogicalType::list_from_logical(&LogicalType::struct_type(
                    &[
                        ("request_id", TypeId::BigInt),
                        ("origin", id),
                        ("destination", id),
                        ("distance", Double),
                    ],
                )))
                .function(read::<TEXT, OD>),
        )?;
        reg.register_scalar(
            builder("within_distance")
                .param(id)
                .param(Double)
                .returns_logical(output("distance", Double))
                .function(read::<TEXT, WITHIN>),
        )?;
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
            builder("distance")
                .param(id)
                .param(id)
                .returns(Double)
                .function(read::<TEXT, POINT>),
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
    if OP == POINT {
        let dst = duckdb_vector_get_data(output).cast::<f64>();
        for (row, item) in graphs.iter().enumerate() {
            let dict = item.dictionary.as_deref().ok_or("missing dictionary")?;
            let a = dict.lookup(Key::read::<TEXT>(&args[1], row))?;
            let b = dict.lookup(Key::read::<TEXT>(&args[2], row))?;
            *dst.add(row) = item
                .graph
                .distance_between(a, b)
                .map_err(|e| e.to_string())?;
        }
        return Ok(());
    }
    if matches!(
        OP,
        MULTI
            | OD
            | WITHIN
            | TOP
            | BOUNDED_TOP
            | COVER
            | IMPACT
            | LOCATE
            | WEIGHTED
            | ASSIGN
            | ASSIGN_WITHIN
            | CAP
            | CAP_WITHIN
            | ROBUST
            | LOCAL
            | N1
            | PAIR
            | MSTART
            | DIVERSE
            | RPAIR
            | RMSTART
            | RDIVERSE
            | ROBUST_WITHIN
            | LOCAL_WITHIN
            | N1_WITHIN
            | PAIR_WITHIN
            | MSTART_WITHIN
            | DIVERSE_WITHIN
            | RPAIR_WITHIN
            | RMSTART_WITHIN
            | RDIVERSE_WITHIN
            | OUTAGE
            | OUTAGE_WITHIN
    ) || facility(OP).is_some()
    {
        return routes::<TEXT, OP>(input, output, &graphs, &args);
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
            CachedGraph::Csr {
                graph,
                id_to_ni,
                ni_to_id,
                ..
            } => {
                if OP != DIST {
                    return Err(super::super::CSR_UNSUPPORTED.into());
                }
                let source = id_to_ni
                    .get(&source_id()?)
                    .ok_or_else(|| "node not in graph".to_string())?;
                scores.extend(
                    super::super::distance::rows(graph.as_ref(), source, ni_to_id)?
                        .into_iter()
                        .map(|(i, x)| (node(i), x)),
                );
            }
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
                valid_path_weights,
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
                    if !valid_path_weights {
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
// Keep dictionaries pinned across reserve. Write strings only after final allocation.
unsafe fn routes<const TEXT: bool, const OP: u8>(
    input: duckdb_data_chunk,
    output: duckdb_vector,
    graphs: &[StoredGraph],
    args: &[VectorReader],
) -> Result<(), String> {
    let mut outages = Vec::new();
    let mut allocations = Vec::new();
    let mut medians = Vec::new();
    let mut plans = Vec::new();
    let mut reports = Vec::new();
    let mut total = 0usize;
    let mut results = Vec::new();
    for (row, item) in graphs.iter().enumerate() {
        let start = results.len();
        let dict = item.dictionary.as_deref().ok_or("missing dictionary")?;
        let graph = &item.graph;
        let ids = graph.route_ids().map_err(|e| e.to_string())?;
        let index = |key| dict.lookup(key).map(|id| ids[&id]);
        let children = |col| -> Result<_, String> {
            let vector = duckdb_data_chunk_get_vector(input, col);
            let ent = &*duckdb_vector_get_data(vector)
                .cast::<duckdb_list_entry>()
                .add(row);
            let n = duckdb_list_vector_get_size(vector);
            let end = ent
                .offset
                .checked_add(ent.length)
                .filter(|&x| x <= n)
                .ok_or("invalid node list")?;
            let child = VectorReader::from_vector(duckdb_list_vector_get_child(vector), n as usize);
            Ok((child, ent.offset as usize..end as usize))
        };
        let list = |col| -> Result<Vec<_>, String> {
            let (child, range) = children(col)?;
            range
                .map(|i| {
                    if !child.is_valid(i) {
                        return Err("NULL node".into());
                    }
                    dict.lookup(Key::read::<TEXT>(&child, i)).map(|id| ids[&id])
                })
                .collect()
        };
        if matches!(
            OP,
            ASSIGN
                | ASSIGN_WITHIN
                | CAP
                | CAP_WITHIN
                | ROBUST
                | LOCAL
                | N1
                | PAIR
                | MSTART
                | DIVERSE
                | RPAIR
                | RMSTART
                | RDIVERSE
                | ROBUST_WITHIN
                | LOCAL_WITHIN
                | N1_WITHIN
                | PAIR_WITHIN
                | MSTART_WITHIN
                | DIVERSE_WITHIN
                | RPAIR_WITHIN
                | RMSTART_WITHIN
                | RDIVERSE_WITHIN
                | OUTAGE
                | OUTAGE_WITHIN
        ) {
            let amounts = |col| -> Result<Vec<_>, String> {
                let (child, range) = children(col)?;
                range
                    .map(|i| {
                        if child.is_valid(i) {
                            Ok(child.read_i64(i))
                        } else {
                            Err("NULL assignment quantity".into())
                        }
                    })
                    .collect()
            };
            let mode = assignment_mode(OP);
            let planning = mode != assignment::Mode::Fixed;
            let radius = matches!(
                OP,
                ASSIGN_WITHIN
                    | CAP_WITHIN
                    | OUTAGE_WITHIN
                    | ROBUST_WITHIN
                    | LOCAL_WITHIN
                    | N1_WITHIN
                    | PAIR_WITHIN
                    | MSTART_WITHIN
                    | DIVERSE_WITHIN
                    | RPAIR_WITHIN
                    | RMSTART_WITHIN
                    | RDIVERSE_WITHIN
            )
            .then(|| args[if planning { 8 } else { 5 }].read_f64(row));
            if matches!(OP, OUTAGE | OUTAGE_WITHIN) {
                let rows = graph
                    .outages((list(1)?, amounts(2)?), (list(3)?, amounts(4)?), radius)
                    .map_err(|e| e.to_string())?;
                let end = total
                    .checked_add(rows.len())
                    .ok_or("outage output too large")?;
                entry(output, row, total, end);
                outages.push((dict, total, rows));
                total = end;
                continue;
            }
            let plan = if planning {
                Some(((list(3)?, amounts(4)?), args[5].read_i32(row), mode))
            } else {
                None
            };
            let d = if planning { 6 } else { 3 };
            let rows = graph
                .assign(
                    (list(1)?, amounts(2)?),
                    (list(d)?, amounts(d + 1)?),
                    radius,
                    plan,
                )
                .map_err(|e| e.to_string())?;
            let end = total
                .checked_add(rows.len())
                .ok_or("assignment output too large")?;
            entry(output, row, total, end);
            allocations.push((dict, total, rows));
            total = end;
            continue;
        }
        if matches!(OP, LOCATE | WEIGHTED) || facility(OP).is_some() {
            let mode = facility(OP);
            let col = if mode.is_some_and(|m| !m.coverage()) {
                4
            } else {
                5
            };
            let demand = if matches!(
                OP,
                WEIGHTED | WMEDIAN | WCENTER | WMED_EX | WCTR_EX | WCOV_EX
            ) {
                let v = duckdb_data_chunk_get_vector(input, col + 1);
                let ent = &*duckdb_vector_get_data(v)
                    .cast::<duckdb_list_entry>()
                    .add(row);
                let n = duckdb_list_vector_get_size(v);
                let end = ent
                    .offset
                    .checked_add(ent.length)
                    .filter(|&x| x <= n)
                    .ok_or("invalid demand list")?;
                let child = VectorReader::from_vector(duckdb_list_vector_get_child(v), n as usize);
                let mut weights = Vec::with_capacity(ent.length as usize);
                for i in ent.offset as usize..end as usize {
                    if !child.is_valid(i) {
                        return Err("NULL demand weight".into());
                    }
                    weights.push(child.read_f64(i));
                }
                Some((list(col)?, weights))
            } else {
                None
            };
            if let Some(mode) = mode {
                let picks = graph
                    .facilities(
                        list(1)?,
                        list(2)?,
                        args[3].read_i32(row),
                        demand,
                        mode,
                        if mode.coverage() {
                            args[4].read_f64(row)
                        } else {
                            0.
                        },
                    )
                    .map_err(|e| e.to_string())?;
                let end = total
                    .checked_add(picks.len())
                    .ok_or("median output too large")?;
                entry(output, row, total, end);
                medians.push((dict, total, picks));
                total = end;
                continue;
            }
            let plan = graph
                .locate(
                    list(1)?,
                    list(2)?,
                    args[3].read_i32(row),
                    args[4].read_f64(row),
                    demand,
                )
                .map_err(|e| e.to_string())?;
            let end = total
                .checked_add(plan.len())
                .ok_or("location output too large")?;
            entry(output, row, total, end);
            plans.push((dict, total, plan));
            total = end;
            continue;
        }
        if matches!(OP, COVER | IMPACT) {
            let report = graph
                .service(list(1)?, args[2].read_f64(row), OP == IMPACT)
                .map_err(|e| e.to_string())?;
            let end = total
                .checked_add(report.len())
                .ok_or("service output too large")?;
            entry(output, row, total, end);
            reports.push((dict, total, report));
            total = end;
            continue;
        }
        match OP {
            TOP | BOUNDED_TOP => {
                let radius = (OP == BOUNDED_TOP).then(|| args[3].read_f64(row));
                for (node, rank, source, d) in graph
                    .ranked(list(1)?, args[2].read_i32(row), radius)
                    .map_err(|e| e.to_string())?
                {
                    results.push((i64::from(rank), dict.key(node), Some(dict.key(source)), d));
                }
            }
            MULTI => {
                let state = graph.nearest(&list(1)?).map_err(|e| e.to_string())?;
                for (i, d) in state.costs.into_iter().enumerate() {
                    results.push((
                        0,
                        dict.key(state.rev.0[i]),
                        (!d.is_nan()).then(|| dict.key(state.owners[i])),
                        if d.is_nan() { f64::INFINITY } else { d },
                    ));
                }
            }
            OD => {
                let state = graph.trips(list(1)?, list(2)?).map_err(|e| e.to_string())?;
                for (i, d) in state.values.into_iter().enumerate() {
                    results.push((
                        i as i64 + 1,
                        dict.key(state.rev[&state.origins[i]]),
                        Some(dict.key(state.rev[&state.destinations[i]])),
                        d,
                    ));
                }
            }
            WITHIN => {
                let u = index(Key::read::<TEXT>(&args[1], row))?;
                for (node, d) in graph
                    .within(u, args[2].read_f64(row))
                    .map_err(|e| e.to_string())?
                {
                    results.push((0, dict.key(node), None, d));
                }
            }
            _ => unreachable!(),
        }
        entry(output, row, start, results.len());
    }
    if matches!(OP, OUTAGE | OUTAGE_WITHIN) {
        let child = resize(output, total)?;
        let cols = std::array::from_fn(|j| duckdb_struct_vector_get_child(child, j as _));
        for (dict, start, rows) in outages {
            for (i, row) in rows.iter().enumerate() {
                row.write(&cols, start + i, |v, i, id| dict.key(id).write(v, i));
            }
        }
        return Ok(());
    }
    if matches!(
        OP,
        ASSIGN
            | ASSIGN_WITHIN
            | CAP
            | CAP_WITHIN
            | ROBUST
            | LOCAL
            | N1
            | PAIR
            | MSTART
            | DIVERSE
            | RPAIR
            | RMSTART
            | RDIVERSE
            | ROBUST_WITHIN
            | LOCAL_WITHIN
            | N1_WITHIN
            | PAIR_WITHIN
            | MSTART_WITHIN
            | DIVERSE_WITHIN
            | RPAIR_WITHIN
            | RMSTART_WITHIN
            | RDIVERSE_WITHIN
    ) {
        let child = resize(output, total)?;
        let cols: Vec<_> = (0..assignment_mode(OP).width() as u64)
            .map(|j| duckdb_struct_vector_get_child(child, j))
            .collect();
        for (dict, start, rows) in allocations {
            for (i, row) in rows.iter().enumerate() {
                row.write(&cols, start + i, |v, i, id| dict.key(id).write(v, i));
            }
        }
        return Ok(());
    }
    if let Some(mode) = facility(OP) {
        let child = resize(output, total)?;
        let cols: Vec<_> = (0..if mode.exact() { 3 } else { 4 })
            .map(|j| duckdb_struct_vector_get_child(child, j))
            .collect();
        for (dict, start, plan) in medians {
            for (i, pick) in plan.iter().enumerate() {
                pick.write(&cols, start + i, |v, i, id| dict.key(id).write(v, i));
            }
        }
        return Ok(());
    }
    if matches!(OP, LOCATE | WEIGHTED) {
        let child = resize(output, total)?;
        let cols: [_; 6] = std::array::from_fn(|j| duckdb_struct_vector_get_child(child, j as _));
        for (dict, start, plan) in plans {
            for (i, pick) in plan.iter().enumerate() {
                pick.write(&cols, start + i, |v, i, id| dict.key(id).write(v, i));
            }
        }
        return Ok(());
    }
    if matches!(OP, COVER | IMPACT) {
        let child = resize(output, total)?;
        let cols: Vec<_> = (0..service::columns(OP == IMPACT, TypeId::Integer).len())
            .map(|i| duckdb_struct_vector_get_child(child, i as _))
            .collect();
        for (dict, offset, mut report) in reports {
            report.write(&cols, offset, report.len(), |v, i, id| {
                dict.key(id).write(v, i)
            });
        }
        return Ok(());
    }
    let child = resize(output, results.len())?;
    if results.is_empty() {
        return Ok(());
    }
    let field = |i| duckdb_struct_vector_get_child(child, i);
    let a = field(u64::from(OP == OD));
    let b = field(if matches!(OP, OD | TOP | BOUNDED_TOP) {
        2
    } else {
        1
    });
    let values = duckdb_vector_get_data(field(match OP {
        OD | TOP | BOUNDED_TOP => 3,
        MULTI => 2,
        _ => 1,
    }))
    .cast::<f64>();
    if OP == MULTI {
        duckdb_vector_ensure_validity_writable(b);
    }
    for (i, (request, node, other, d)) in results.into_iter().enumerate() {
        if OP == OD {
            *duckdb_vector_get_data(field(0)).cast::<i64>().add(i) = request;
        }
        if matches!(OP, TOP | BOUNDED_TOP) {
            *duckdb_vector_get_data(field(1)).cast::<i32>().add(i) = request as i32;
        }
        node.write(a, i);
        if OP == MULTI {
            duckdb_validity_set_row_validity(
                duckdb_vector_get_validity(b),
                i as u64,
                other.is_some(),
            );
        }
        if let Some(key) = other {
            key.write(b, i);
        }
        *values.add(i) = d;
    }
    Ok(())
}

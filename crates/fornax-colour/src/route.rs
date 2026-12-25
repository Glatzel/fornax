//! Conversion route and graph formatting in Mermaid, Unicode/ASCII box-flow,
//! short/detailed text, and Graphviz DOT formats.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::graph::{
    ColourNode, ConversionGraph, ConversionPlan, FusionGroup, NodeCategory, StepKind,
};
use crate::math::Mat3;
use crate::scalar::ColourFloat;

/// Output format for printing or serializing a [`ConversionPlan`] route.
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, RouteFormat, describe_conversion_path};
///
/// let mermaid = describe_conversion_path(
///     &ColourNode::srgb(),
///     &ColourNode::oklab(),
///     RouteFormat::Mermaid,
/// )?;
/// assert!(mermaid.starts_with("flowchart LR"));
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum RouteFormat {
    /// Mermaid flowchart (`flowchart LR` or `TD`) with category shapes and
    /// optional fused-matrix subgraphs.
    #[default]
    Mermaid,
    /// Terminal-friendly vertical Unicode box-flow diagram (`┌─┐ │ ▼ └─┘`).
    Unicode,
    /// Pure-ASCII vertical box-flow diagram (`+-+ | v +-+`).
    Ascii,
    /// Compact single-line chain (`Source --[fn]--> ... --> Target`), matching
    /// `colour.describe_conversion_path(..., mode="Short")`.
    Short,
    /// Numbered multi-line breakdown with step descriptions, 3x3 matrices, and
    /// fused-matrix summary, matching `colour.describe_conversion_path(...,
    /// mode="Long")`.
    Detailed,
    /// Graphviz DOT `digraph`.
    Dot,
}

/// Flow orientation for Mermaid route diagrams.
///
/// # Examples
///
/// ```
/// use fornax_colour::MermaidDirection;
///
/// assert_eq!(MermaidDirection::default(), MermaidDirection::LeftToRight);
/// ```
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub enum MermaidDirection {
    /// Horizontal left-to-right (`flowchart LR`).
    #[default]
    LeftToRight,
    /// Vertical top-down (`flowchart TD`).
    TopDown,
}

impl MermaidDirection {
    const fn keyword(self) -> &'static str {
        match self {
            Self::LeftToRight => "LR",
            Self::TopDown => "TD",
        }
    }
}

/// Options controlling Mermaid flowchart rendering for [`ConversionPlan`].
///
/// # Examples
///
/// ```
/// use fornax_colour::{ColourNode, MermaidDirection, MermaidOptions, plan};
///
/// let p = plan(&ColourNode::prophoto_rgb(), &ColourNode::srgb())?;
/// let opts = MermaidOptions {
///     direction: MermaidDirection::TopDown,
///     show_fusion: true,
///     include_fence: true,
/// };
/// let out = p.to_mermaid_with(&opts);
/// assert!(out.starts_with("```mermaid\nflowchart TD"));
/// assert!(out.ends_with("```"));
/// # Ok::<(), fornax_colour::ColourError>(())
/// ```
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
pub struct MermaidOptions {
    /// Flowchart orientation (`LR` or `TD`).
    pub direction: MermaidDirection,
    /// Highlight fused linear 3x3 matrix stages with Mermaid `subgraph` blocks.
    pub show_fusion: bool,
    /// Wrap the output in a Markdown ```` ```mermaid ```` code fence.
    pub include_fence: bool,
}

impl Default for MermaidOptions {
    fn default() -> Self {
        Self {
            direction: MermaidDirection::LeftToRight,
            show_fusion: true,
            include_fence: false,
        }
    }
}

pub(crate) fn format_plan<T: ColourFloat>(plan: &ConversionPlan<T>, format: RouteFormat) -> String {
    match format {
        RouteFormat::Mermaid => format_plan_mermaid(plan, &MermaidOptions::default()),
        RouteFormat::Unicode => format_plan_box_flow(plan, true),
        RouteFormat::Ascii => format_plan_box_flow(plan, false),
        RouteFormat::Short => format_plan_short(plan),
        RouteFormat::Detailed => format_plan_detailed(plan),
        RouteFormat::Dot => format_plan_dot(plan),
    }
}

pub(crate) fn format_plan_mermaid<T: ColourFloat>(
    plan: &ConversionPlan<T>,
    options: &MermaidOptions,
) -> String {
    let mut out = String::new();
    if options.include_fence {
        out.push_str("```mermaid\n");
    }
    let _ = writeln!(out, "flowchart {}", options.direction.keyword());

    let steps = plan.steps();
    if steps.is_empty() {
        let label = escape_mermaid(&plan.source().to_string());
        let _ = writeln!(out, "    n0{}", mermaid_shape(plan.source(), &label));
        if options.include_fence {
            out.push_str("```");
        }
        return out.trim_end().to_string();
    }

    let mut node_list = Vec::with_capacity(steps.len() + 1);
    node_list.push(plan.source());
    for step in steps {
        node_list.push(&step.target);
    }

    for (idx, node) in node_list.iter().enumerate() {
        let label = escape_mermaid(&node.to_string());
        let _ = writeln!(out, "    n{idx}{}", mermaid_shape(node, &label));
    }

    let fusion_groups = if options.show_fusion {
        plan.fusion_groups()
    } else {
        &[]
    };

    let mut step_idx = 0usize;
    let mut group_cursor = 0usize;
    while step_idx < steps.len() {
        if let Some(group) = fusion_groups.get(group_cursor)
            && step_idx == group.start_step
        {
            let count = group.end_step - group.start_step + 1;
            let _ = writeln!(
                out,
                "    subgraph fused_{group_cursor} [\"Fused 3x3 Linear Transform ({count} steps)\"]"
            );
            for (inner_idx, step) in steps
                .iter()
                .enumerate()
                .take(group.end_step + 1)
                .skip(group.start_step)
            {
                let edge_label = escape_mermaid(&step.label);
                let _ = writeln!(
                    out,
                    "        n{inner_idx} -->|\"{edge_label}\"| n{}",
                    inner_idx + 1
                );
            }
            out.push_str("    end\n");
            step_idx = group.end_step + 1;
            group_cursor += 1;
            continue;
        }

        let step = &steps[step_idx];
        let edge_label = escape_mermaid(&step.label);
        let _ = writeln!(
            out,
            "    n{step_idx} -->|\"{edge_label}\"| n{}",
            step_idx + 1
        );
        step_idx += 1;
    }

    if options.include_fence {
        out.push_str("```");
    }
    out.trim_end().to_string()
}

pub(crate) fn format_plan_box_flow<T: ColourFloat>(
    plan: &ConversionPlan<T>,
    unicode: bool,
) -> String {
    let steps = plan.steps();
    let mut out = String::new();
    let (tl, tr, bl, br, h, v, arrow) = if unicode {
        ('┌', '┐', '└', '┘', '─', '│', '▼')
    } else {
        ('+', '+', '+', '+', '-', '|', 'v')
    };

    let mut node_labels = Vec::with_capacity(steps.len() + 1);
    node_labels.push(plan.source().to_string());
    for step in steps {
        node_labels.push(step.target.to_string());
    }

    let box_width = node_labels
        .iter()
        .map(|s| s.chars().count() + 4)
        .max()
        .unwrap_or(10)
        .max(12);
    let inner_width = box_width - 2;
    let center = box_width / 2;

    let draw_box = |buf: &mut String, text: &str| {
        let pad_total = inner_width.saturating_sub(text.chars().count());
        let pad_left = pad_total / 2;
        let pad_right = pad_total - pad_left;
        let _ = writeln!(buf, "{tl}{}{tr}", h.to_string().repeat(inner_width));
        let _ = writeln!(
            buf,
            "{v}{}{text}{}{v}",
            " ".repeat(pad_left),
            " ".repeat(pad_right)
        );
        let _ = writeln!(buf, "{bl}{}{br}", h.to_string().repeat(inner_width));
    };

    draw_box(&mut out, &node_labels[0]);

    for (idx, step) in steps.iter().enumerate() {
        let fusion_tag = find_fusion_group(plan.fusion_groups(), idx)
            .map(|g| format!(" [fused {}-{}]", g.start_step + 1, g.end_step + 1))
            .unwrap_or_default();
        let _ = writeln!(out, "{}{v}", " ".repeat(center));
        let _ = writeln!(out, "{}{v}  {}{fusion_tag}", " ".repeat(center), step.label);
        let _ = writeln!(out, "{}{arrow}", " ".repeat(center));
        draw_box(&mut out, &node_labels[idx + 1]);
    }

    if let Some(fused) = plan.fused_matrix() {
        let _ = writeln!(out);
        let _ = writeln!(out, "Fused 3x3 linear matrix:");
        format_matrix_lines(&mut out, &fused, "  ");
    }

    out.trim_end().to_string()
}

pub(crate) fn format_plan_short<T: ColourFloat>(plan: &ConversionPlan<T>) -> String {
    let steps = plan.steps();
    if steps.is_empty() {
        return format!("{} (identity)", plan.source());
    }
    let mut out = plan.source().to_string();
    for step in steps {
        let _ = write!(out, " --[{}]--> {}", step.function_name, step.target);
    }
    out
}

pub(crate) fn format_plan_detailed<T: ColourFloat>(plan: &ConversionPlan<T>) -> String {
    let mut out = String::new();
    let steps = plan.steps();
    let bar = "=".repeat(72);

    let _ = writeln!(out, "{bar}");
    let _ = writeln!(
        out,
        "Conversion path: {} -> {}",
        plan.source(),
        plan.target()
    );
    let _ = writeln!(
        out,
        "Steps: {} | Fused 3x3 groups: {}",
        steps.len(),
        plan.fusion_groups().len()
    );
    let _ = writeln!(out, "{bar}");

    if steps.is_empty() {
        let _ = writeln!(out, "Identity conversion (source == target, no-op).");
        return out.trim_end().to_string();
    }

    for (idx, step) in steps.iter().enumerate() {
        let _ = writeln!(out, "[{}] {} -> {}", idx + 1, step.source, step.target);
        let _ = writeln!(out, "    function : {}", step.function_name);
        let _ = writeln!(out, "    detail   : {}", step.description);
        match &step.kind {
            StepKind::LinearMatrix(m) => {
                let _ = writeln!(out, "    matrix   :");
                format_matrix_lines(&mut out, m, "      ");
            }
            StepKind::ChromaticAdaptation {
                source,
                target,
                cat,
                matrix,
            } => {
                let _ = writeln!(out, "    cat      : {cat} ({source} -> {target})");
                let _ = writeln!(out, "    matrix   :");
                format_matrix_lines(&mut out, matrix, "      ");
            }
            StepKind::TransferDecode(tf) => {
                let _ = writeln!(out, "    transfer : decode {tf}");
            }
            StepKind::TransferEncode(tf) => {
                let _ = writeln!(out, "    transfer : encode {tf}");
            }
            StepKind::Identity | StepKind::NonLinear | StepKind::Custom => {}
        }
    }

    if !plan.fusion_groups().is_empty() {
        let _ = writeln!(out, "{:-<72}", "");
        for (g_idx, group) in plan.fusion_groups().iter().enumerate() {
            let _ = writeln!(
                out,
                "Fused group #{}: steps {}..={} collapsed into single 3x3 matrix:",
                g_idx + 1,
                group.start_step + 1,
                group.end_step + 1
            );
            format_matrix_lines(&mut out, &group.matrix, "  ");
        }
    }

    out.trim_end().to_string()
}

pub(crate) fn format_plan_dot<T: ColourFloat>(plan: &ConversionPlan<T>) -> String {
    let mut out = String::new();
    out.push_str("digraph conversion_route {\n");
    out.push_str("    rankdir=LR;\n");
    out.push_str("    node [shape=box];\n");

    let steps = plan.steps();
    if steps.is_empty() {
        let label = escape_dot(&plan.source().to_string());
        let _ = writeln!(out, "    n0 [label=\"{label}\"];");
        out.push('}');
        return out;
    }

    let mut node_list = Vec::with_capacity(steps.len() + 1);
    node_list.push(plan.source());
    for step in steps {
        node_list.push(&step.target);
    }

    for (idx, node) in node_list.iter().enumerate() {
        let label = escape_dot(&node.to_string());
        let shape = match node.category() {
            NodeCategory::Rgb => "box",
            NodeCategory::Tristimulus => "diamond",
            NodeCategory::Perceptual => "ellipse",
            NodeCategory::Cylindrical => "hexagon",
            NodeCategory::Custom => "box",
        };
        let _ = writeln!(out, "    n{idx} [label=\"{label}\", shape={shape}];");
    }

    let fusion_groups = plan.fusion_groups();
    let mut step_idx = 0usize;
    let mut group_cursor = 0usize;
    while step_idx < steps.len() {
        if let Some(group) = fusion_groups.get(group_cursor)
            && step_idx == group.start_step
        {
            let _ = writeln!(out, "    subgraph cluster_fused_{group_cursor} {{");
            let _ = writeln!(out, "        label=\"Fused 3x3 Linear Transform\";");
            for (inner_idx, step) in steps
                .iter()
                .enumerate()
                .take(group.end_step + 1)
                .skip(group.start_step)
            {
                let edge_label = escape_dot(&step.label);
                let _ = writeln!(
                    out,
                    "        n{inner_idx} -> n{} [label=\"{edge_label}\"];",
                    inner_idx + 1
                );
            }
            out.push_str("    }\n");
            step_idx = group.end_step + 1;
            group_cursor += 1;
            continue;
        }

        let step = &steps[step_idx];
        let edge_label = escape_dot(&step.label);
        let _ = writeln!(
            out,
            "    n{step_idx} -> n{} [label=\"{edge_label}\"];",
            step_idx + 1
        );
        step_idx += 1;
    }

    out.push('}');
    out
}

pub(crate) fn format_graph_mermaid<T: ColourFloat>(graph: &ConversionGraph<T>) -> String {
    let mut out = String::from("flowchart LR\n");
    let nodes = graph.nodes();
    let mut id_map = HashMap::with_capacity(nodes.len());
    for (idx, node) in nodes.iter().enumerate() {
        id_map.insert(node.clone(), idx);
        let label = escape_mermaid(&node.to_string());
        let _ = writeln!(out, "    n{idx}{}", mermaid_shape(node, &label));
    }

    for (src, dst, label) in graph.raw_edges() {
        if let (Some(&s), Some(&d)) = (id_map.get(&src), id_map.get(&dst)) {
            let escaped = escape_mermaid(label);
            let _ = writeln!(out, "    n{s} -->|\"{escaped}\"| n{d}");
        }
    }

    out.trim_end().to_string()
}

pub(crate) fn format_graph_dot<T: ColourFloat>(graph: &ConversionGraph<T>) -> String {
    let mut out = String::from("digraph colour_conversion_graph {\n    rankdir=LR;\n");
    let nodes = graph.nodes();
    let mut id_map = HashMap::with_capacity(nodes.len());
    for (idx, node) in nodes.iter().enumerate() {
        id_map.insert(node.clone(), idx);
        let label = escape_dot(&node.to_string());
        let _ = writeln!(out, "    n{idx} [label=\"{label}\"];");
    }

    for (src, dst, label) in graph.raw_edges() {
        if let (Some(&s), Some(&d)) = (id_map.get(&src), id_map.get(&dst)) {
            let escaped = escape_dot(label);
            let _ = writeln!(out, "    n{s} -> n{d} [label=\"{escaped}\"];");
        }
    }

    out.push('}');
    out
}

fn find_fusion_group<T: ColourFloat>(
    groups: &[FusionGroup<T>],
    step_idx: usize,
) -> Option<&FusionGroup<T>> {
    groups
        .iter()
        .find(|g| step_idx >= g.start_step && step_idx <= g.end_step)
}

fn mermaid_shape<T: ColourFloat>(node: &ColourNode<T>, escaped_label: &str) -> String {
    match node.category() {
        NodeCategory::Rgb => format!("[\"{escaped_label}\"]"),
        NodeCategory::Tristimulus => format!("{{\"{escaped_label}\"}}"),
        NodeCategory::Perceptual => format!("([\"{escaped_label}\"])"),
        NodeCategory::Cylindrical => format!("(\"{escaped_label}\")"),
        NodeCategory::Custom => format!("[[\"{escaped_label}\"]]"),
    }
}

fn escape_mermaid(input: &str) -> String { input.replace('"', "&quot;") }

fn escape_dot(input: &str) -> String { input.replace('\\', "\\\\").replace('"', "\\\"") }

fn format_matrix_lines<T: ColourFloat>(out: &mut String, matrix: &Mat3<T>, indent: &str) {
    for row in matrix {
        let _ = writeln!(
            out,
            "{indent}[{:>11.7}, {:>11.7}, {:>11.7}]",
            row[0].to_f64(),
            row[1].to_f64(),
            row[2].to_f64()
        );
    }
}

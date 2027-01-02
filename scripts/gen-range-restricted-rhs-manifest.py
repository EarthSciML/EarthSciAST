#!/usr/bin/env python3
"""Write tests/conformance/range_restricted_rhs/manifest.json.

    python3 scripts/gen-range-restricted-rhs-manifest.py           # write it
    python3 scripts/gen-range-restricted-rhs-manifest.py --check   # diff only

The case table below is the source of truth: the documents, decompositions,
selections and expected halo reports. This script derives the tile boxes of
every tiling (1x1, 2x1, 3x2 uneven, a tile narrower than the boundary band, two
tiles sharing one rank storage box) and the seeded lane plans, so that every
binding reads the same explicit boxes and cell lists rather than re-deriving
them. See tests/conformance/range_restricted_rhs/README.md and
CONFORMANCE_SPEC.md §5.50.
"""

from __future__ import annotations

import argparse
import json
import os
import random
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
SUITE = os.path.join(ROOT, "tests", "conformance", "range_restricted_rhs")
MANIFEST = os.path.join(SUITE, "manifest.json")

ALL = "all"

# Global extents of the decomposed and face sets each document declares, after
# the case's metaparameters are bound.
EXTENTS = {
    "stencil_1d_centered": {"x": 12},
    "stencil_2d_centered": {"x": 9, "y": 7},
    "observed_chain": {"x": 14},
    "face_state_1d": {"x": 10, "x_nodes": 11},
    "selection_two_operator": {"x": 10},
    "global_horizontal_sum": {"x": 6, "y": 5},
    "global_scalar_state": {"x": 6},
    "esd_ppm_1d_periodic": {"x": 16},
    "esd_ppm_1d_inflow": {"x": 16},
    "esd_heat_1d_zero_flux": {"x": 16},
    "esd_latlon3d_zonal_ppm": {"lon": 16, "lat": 5},
    "esd_latlon3d_meridional_zero_grad": {"lon": 8, "lat": 10},
    "esd_latlon3d_regional_inflow": {"lon": 12, "lat": 9, "lon_nodes": 13, "lat_nodes": 10},
}

DOCS = {
    "stencil_1d_centered": {"document": "fixtures/stencil_1d_centered.esm"},
    "stencil_2d_centered": {"document": "fixtures/stencil_2d_centered.esm"},
    "element_reads": {"document": "fixtures/element_reads.esm"},
    "element_reads_cost": {"document": "fixtures/element_reads_cost.esm"},
    "observed_chain": {"document": "fixtures/observed_chain.esm"},
    "face_state_1d": {"document": "fixtures/face_state_1d.esm"},
    "selection_two_operator": {"document": "fixtures/selection_two_operator.esm"},
    "lanes_pointwise": {"document": "fixtures/lanes_pointwise.esm"},
    "lanes_column": {"document": "fixtures/lanes_column.esm"},
    "lanes_surface_region": {"document": "fixtures/lanes_surface_region.esm"},
    "lanes_time_observed_ic": {"document": "fixtures/lanes_time_observed_ic.esm"},
    "lanes_data_and_time_observeds": {"document": "fixtures/lanes_data_and_time_observeds.esm"},
    "lanes_args_operand_list": {"document": "fixtures/lanes_args_operand_list.esm"},
    "lanes_forcing_contraction": {"document": "fixtures/lanes_forcing_contraction.esm"},
    "lanes_elementwise_by_name": {"document": "fixtures/lanes_elementwise_by_name.esm"},
    "lanes_time_observed_whole_domain": {
        "document": "fixtures/lanes_time_observed_whole_domain.esm"
    },
    "lanes_scalar_model": {"document": "fixtures/lanes_scalar_model.esm"},
    "lanes_shares": {"document": "fixtures/lanes_shares.esm"},
    "lanes_shares_columns": {"document": "fixtures/lanes_shares_columns.esm"},
    "lanes_shares_own_axes": {"document": "fixtures/lanes_shares_own_axes.esm"},
    "lanes_shares_operators": {"document": "fixtures/lanes_shares_operators.esm"},
    "lanes_array_shares": {"document": "fixtures/lanes_array_shares.esm"},
    "lanes_array_shares_columns": {"document": "fixtures/lanes_array_shares_columns.esm"},
    "lanes_array_shares_operators": {"document": "fixtures/lanes_array_shares_operators.esm"},
    "lanes_select": {"document": "fixtures/lanes_select.esm"},
    "lanes_makearray_overwrite": {"document": "fixtures/lanes_makearray_overwrite.esm"},
    "lanes_makearray_many_regions": {"document": "fixtures/lanes_makearray_many_regions.esm"},
    "lanes_makearray_one_cell_set": {"document": "fixtures/lanes_makearray_one_cell_set.esm"},
    "lanes_makearray_one_cell_elementwise": {
        "document": "fixtures/lanes_makearray_one_cell_elementwise.esm"
    },
    "lanes_makearray_one_level_region": {
        "document": "fixtures/lanes_makearray_one_level_region.esm"
    },
    "lanes_refuse_fixed_cell": {"document": "fixtures/lanes_refuse_fixed_cell.esm"},
    "lanes_recurrence_other_axis": {"document": "fixtures/lanes_recurrence_other_axis.esm"},
    "lanes_index_elementwise": {"document": "fixtures/lanes_index_elementwise.esm"},
    "global_horizontal_sum": {"document": "fixtures/global_horizontal_sum.esm"},
    "global_scalar_state": {"document": "fixtures/global_scalar_state.esm"},
    "esd_ppm_1d_periodic": {
        "document": "fixtures/esd/problems/advection_1d_ppm_periodic.esm",
        "metaparameters": {"N": 16},
    },
    "esd_ppm_1d_inflow": {
        "document": "fixtures/esd/problems/advection_1d_inflow_ppm.esm",
        "metaparameters": {"N": 16},
    },
    "esd_heat_1d_zero_flux": {
        "document": "fixtures/esd/problems/heat_1d_varcoeff_zero_flux.esm",
        "metaparameters": {"N": 16},
    },
    "esd_latlon3d_zonal_ppm": {
        "document": "fixtures/esd/problems/latlon3d_advection_zonal_ppm.esm",
        "metaparameters": {"NLON": 16},
    },
    "esd_latlon3d_meridional_zero_grad": {
        "document": "fixtures/esd/problems/latlon3d_advection_meridional_zero_grad.esm",
        "metaparameters": {"NLAT": 10},
    },
    "esd_latlon3d_regional_inflow": {
        "document": "fixtures/esd/problems/latlon3d_transport_cwc_regional_inflow.esm"
    },
}


def axis(index_set, period=None):
    return {"index_set": index_set, "period": period}


def dec(axes, faces=()):
    return {"axes": axes, "faces": [list(f) for f in faces]}


def halo(*rows):
    return [{"variable": v, "index_set": s, "lo": lo, "hi": hi} for v, s, lo, hi in rows]


SELECT_ALL = {"writes": ALL, "terms": ALL}

# Tile-partition cases: (case id, document key, selection, decomposition,
# expected halo, covers).
ADV = [{"component": "Adv"}]
CHEM = [{"component": "Chem"}]
EMIS = [{"coupling": 0}]
NO2, O3 = "Chem.NO2", "Chem.O3"

# The halo of the regional-inflow document. Only mq and m are read (through
# q = mq / m); dev is written but never read, and Mx, My are state-free. The
# monotone flux-form PPM divergence reaches three cells low and two high, but
# the inflow slabs [1,1] and [2,2] read q[1..4] and q[1..5], three cells high.
# On a uniform grid those reads carry an exact-zero coefficient, so perturbing
# the state does not see them; the halo counts reads, and a zero times a
# missing or NaN cell is not zero.
REGIONAL_INFLOW_ROWS = [
    ("TransportCWCRegionalInflow.m", "lat", 3, 3),
    ("TransportCWCRegionalInflow.m", "lon", 3, 3),
    ("TransportCWCRegionalInflow.mq", "lat", 3, 3),
    ("TransportCWCRegionalInflow.mq", "lon", 3, 3),
]

TILE_CASES = [
    (
        "stencil_1d_centered",
        "stencil_1d_centered",
        SELECT_ALL,
        dec([axis("x")]),
        halo(("Stencil1D.u", "x", 1, 1)),
        ["tile_partition", "zero_ghost", "region_overwrite"],
    ),
    (
        "stencil_2d_centered",
        "stencil_2d_centered",
        SELECT_ALL,
        dec([axis("x", 9), axis("y")]),
        halo(
            ("Stencil2D.u", "x", 1, 1),
            ("Stencil2D.u", "y", 1, 1),
            ("Stencil2D.v", "x", 0, 0),
            ("Stencil2D.v", "y", 1, 1),
        ),
        ["tile_partition", "explicit_wrap", "zero_ghost"],
    ),
    (
        "observed_chain",
        "observed_chain",
        SELECT_ALL,
        dec([axis("x")]),
        halo(("Chain.u", "x", 3, 3)),
        ["tile_partition", "observed_need_box", "halo_composition"],
    ),
    (
        "face_state_1d",
        "face_state_1d",
        SELECT_ALL,
        dec([axis("x")], [("x_nodes", "x")]),
        halo(("Staggered.U", "x_nodes", 0, 1), ("Staggered.h", "x", 1, 0)),
        ["tile_partition", "face_ownership"],
    ),
    (
        "esd_ppm_1d_periodic",
        "esd_ppm_1d_periodic",
        SELECT_ALL,
        dec([axis("x", 16)]),
        halo(("AdvectionPPM.u", "x", 3, 2)),
        ["tile_partition", "boundary_regions", "explicit_wrap"],
    ),
    (
        "esd_ppm_1d_inflow",
        "esd_ppm_1d_inflow",
        SELECT_ALL,
        dec([axis("x")]),
        halo(("AdvectionPPMInflow.u", "x", 3, 2)),
        ["tile_partition", "boundary_regions", "inflow"],
    ),
    (
        "esd_heat_1d_zero_flux",
        "esd_heat_1d_zero_flux",
        SELECT_ALL,
        dec([axis("x")]),
        halo(("Heat.u", "x", 1, 1)),
        ["tile_partition", "boundary_regions", "no_flux"],
    ),
    (
        "esd_latlon3d_zonal_ppm",
        "esd_latlon3d_zonal_ppm",
        SELECT_ALL,
        dec([axis("lon", 16), axis("lat")], [("lon_nodes", "lon"), ("lat_nodes", "lat")]),
        halo(("ZonalAdvectionPPM3d.u", "lat", 0, 0), ("ZonalAdvectionPPM3d.u", "lon", 3, 2)),
        ["tile_partition", "boundary_regions", "explicit_wrap"],
    ),
    (
        "esd_latlon3d_meridional_zero_grad",
        "esd_latlon3d_meridional_zero_grad",
        SELECT_ALL,
        dec([axis("lon", 8), axis("lat")], [("lon_nodes", "lon"), ("lat_nodes", "lat")]),
        halo(("MeridionalAdvection3d.u", "lat", 1, 1), ("MeridionalAdvection3d.u", "lon", 0, 0)),
        ["tile_partition", "boundary_regions", "zero_gradient"],
    ),
    (
        "esd_latlon3d_regional_inflow",
        "esd_latlon3d_regional_inflow",
        SELECT_ALL,
        dec([axis("lon"), axis("lat")], [("lon_nodes", "lon"), ("lat_nodes", "lat")]),
        halo(*REGIONAL_INFLOW_ROWS),
        [
            "tile_partition",
            "boundary_regions",
            "inflow",
            "halo_operands",
            "face_field",
            "observed_need_box",
        ],
    ),
    (
        "selection_adv_tiles",
        "selection_two_operator",
        {"writes": [NO2, O3], "terms": ADV},
        dec([axis("x")]),
        halo((NO2, "x", 1, 0), (O3, "x", 1, 0)),
        ["tile_partition", "selection"],
    ),
    (
        "selection_emis_tiles",
        "selection_two_operator",
        {"writes": [NO2], "terms": EMIS},
        dec([axis("x")]),
        halo((O3, "x", 0, 0)),
        ["tile_partition", "selection", "aux"],
    ),
    (
        "global_horizontal_sum_uncut",
        "global_horizontal_sum",
        SELECT_ALL,
        dec([axis("y")]),
        halo(("Sum.u", "y", 0, 0)),
        ["tile_partition", "contraction_along_whole_axis"],
    ),
]


def splits(n, parts):
    """Uneven contiguous split of 1..n into `parts` pieces (larger pieces last)."""
    base, extra = divmod(n, parts)
    sizes = [base + (1 if i >= parts - extra else 0) for i in range(parts)]
    out, lo = [], 1
    for s in sizes:
        out.append([lo, lo + s - 1])
        lo += s
    return out


def axis_dilation(h, axes, faces):
    """Per decomposed cell set: the (lo, hi) storage dilation the halo implies."""
    face_of = {f: c for f, c in faces}
    dil = {a["index_set"]: [0, 0] for a in axes}
    for row in h:
        s = row["index_set"]
        if s in dil:
            lo, hi = row["lo"], row["hi"]
            cell = s
        elif s in face_of:
            # Storage faces are the storage cells plus one (RFC §1), so a face
            # reach of hi needs hi - 1 cells beyond the owned ones.
            cell, lo, hi = face_of[s], row["lo"], max(row["hi"] - 1, 0)
        else:
            continue
        d = dil[cell]
        d[0], d[1] = max(d[0], lo), max(d[1], hi)
    return dil


def tile(owned, dil):
    return {
        "owned": {s: list(r) for s, r in owned.items()},
        "storage": {s: [r[0] - dil[s][0], r[1] + dil[s][1]] for s, r in owned.items()},
    }


def tilings(ext, axes, h, faces):
    sets = [a["index_set"] for a in axes]
    dil = axis_dilation(h, axes, faces)
    full = {s: [1, ext[s]] for s in sets}
    a0 = sets[0]
    out = [{"id": "1x1", "tiles": [tile(full, dil)]}]

    def grid(p0, p1):
        r0 = splits(ext[a0], p0)
        rest = sets[1:]
        r1 = splits(ext[rest[0]], p1) if rest else [None]
        tiles = []
        for b in r1:
            for a in r0:
                o = dict(full)
                o[a0] = a
                if rest:
                    o[rest[0]] = b
                tiles.append(tile(o, dil))
        return tiles

    out.append({"id": "2x1", "tiles": grid(2, 1)})
    out.append({"id": "3x2" if len(sets) > 1 else "3", "tiles": grid(3, 2)})
    # One tile narrower than the boundary band: owned 1..2 along the first axis.
    n0 = ext[a0]
    mid = 2 + (n0 - 2) // 2
    narrow = []
    for a in ([1, 2], [3, mid], [mid + 1, n0]):
        o = dict(full)
        o[a0] = a
        narrow.append(tile(o, dil))
    out.append({"id": "narrow", "tiles": narrow})
    # Two tiles of one rank sharing one storage box: the whole domain.
    shared = []
    for a in splits(n0, 2):
        o = dict(full)
        o[a0] = a
        shared.append(
            {
                "owned": {s: list(r) for s, r in o.items()},
                "storage": {s: list(r) for s, r in full.items()},
            }
        )
    out.append({"id": "rank_storage", "tiles": shared, "shared_storage": True})
    return out


def doc_ref(key):
    d = {"document": DOCS[key]["document"]}
    if "metaparameters" in DOCS[key]:
        d["metaparameters"] = DOCS[key]["metaparameters"]
    return d


def tile_cases():
    cases = []
    for cid, key, sel, dc, h, covers in TILE_CASES:
        c = {
            "id": cid,
            "kind": "tile_partition",
            **doc_ref(key),
            "selection": sel,
            "decomposition": dc,
            "halo": h,
            "tilings": tilings(EXTENTS[key], dc["axes"], h, dc["faces"]),
            "covers": covers,
        }
        cases.append(c)
    return cases


def err(code, **detail):
    return {"code": code, **detail}


def box_cases():
    """Single-tile cases: a storage box one cell short, a dead halo left out,
    and every range_box_invalid shape."""
    x = dec([axis("x")])
    return [
        {
            "id": "observed_chain_storage_short",
            "kind": "tile_error",
            **doc_ref("observed_chain"),
            "selection": SELECT_ALL,
            "decomposition": x,
            "tile": {"owned": {"x": [5, 9]}, "storage": {"x": [3, 12]}},
            "expect_error": err(
                "range_halo_insufficient", variable="Chain.u", index_set="x", missing=[2, 2]
            ),
            "covers": ["halo_insufficient"],
        },
        {
            "id": "zonal_ppm_storage_short_across_seam",
            "kind": "tile_error",
            **doc_ref("esd_latlon3d_zonal_ppm"),
            "selection": SELECT_ALL,
            "decomposition": dec([axis("lon", 16), axis("lat")]),
            "tile": {
                "owned": {"lon": [1, 8], "lat": [1, 5]},
                "storage": {"lon": [-1, 10], "lat": [1, 5]},
            },
            "expect_error": err(
                "range_halo_insufficient",
                variable="ZonalAdvectionPPM3d.u",
                index_set="lon",
                missing=[-2, -2],
            ),
            "covers": ["halo_insufficient", "explicit_wrap"],
        },
        {
            "id": "observed_chain_dead_halo_omitted",
            "kind": "tile_ok",
            **doc_ref("observed_chain"),
            "selection": SELECT_ALL,
            "decomposition": x,
            "tile": {"owned": {"x": [1, 4]}, "storage": {"x": [1, 7]}},
            "covers": ["dead_halo"],
        },
        {
            "id": "box_owned_outside_domain",
            "kind": "tile_error",
            **doc_ref("stencil_1d_centered"),
            "selection": SELECT_ALL,
            "decomposition": x,
            "tile": {"owned": {"x": [0, 4]}, "storage": {"x": [-1, 5]}},
            "expect_error": err("range_box_invalid", index_set="x"),
            "covers": ["box_invalid"],
        },
        {
            "id": "box_owned_outside_storage",
            "kind": "tile_error",
            **doc_ref("stencil_1d_centered"),
            "selection": SELECT_ALL,
            "decomposition": x,
            "tile": {"owned": {"x": [3, 6]}, "storage": {"x": [4, 8]}},
            "expect_error": err("range_box_invalid", index_set="x"),
            "covers": ["box_invalid"],
        },
        {
            "id": "box_unknown_index_set",
            "kind": "tile_error",
            **doc_ref("stencil_1d_centered"),
            "selection": SELECT_ALL,
            "decomposition": dec([axis("z")]),
            "tile": {"owned": {"z": [1, 2]}, "storage": {"z": [0, 3]}},
            "expect_error": err("range_box_invalid", index_set="z"),
            "covers": ["box_invalid"],
        },
        {
            "id": "box_face_set_not_against_decomposed_axis",
            "kind": "tile_error",
            **doc_ref("face_state_1d"),
            "selection": SELECT_ALL,
            "decomposition": dec([axis("x")], [("x_nodes", "y")]),
            "tile": {"owned": {"x": [1, 5]}, "storage": {"x": [0, 5]}},
            "expect_error": err("range_box_invalid", index_set="x_nodes"),
            "covers": ["box_invalid"],
        },
    ]


def refusal_cases():
    xy = dec([axis("x"), axis("y")])
    return [
        {
            "id": "global_horizontal_sum_halo",
            "kind": "halo_error",
            **doc_ref("global_horizontal_sum"),
            "selection": SELECT_ALL,
            "decomposition": xy,
            "expect_error": err("range_global_locality", index_set="x"),
            "covers": ["decision_8"],
        },
        {
            "id": "global_horizontal_sum_restrict",
            "kind": "tile_error",
            **doc_ref("global_horizontal_sum"),
            "selection": SELECT_ALL,
            "decomposition": xy,
            "tile": {"owned": {"x": [1, 3], "y": [1, 5]}, "storage": {"x": [1, 6], "y": [1, 5]}},
            "expect_error": err("range_global_locality", index_set="x"),
            "covers": ["decision_8"],
        },
        {
            "id": "global_scalar_state_restrict",
            "kind": "tile_error",
            **doc_ref("global_scalar_state"),
            "selection": SELECT_ALL,
            "decomposition": dec([axis("x")]),
            "tile": {"owned": {"x": [1, 3]}, "storage": {"x": [1, 3]}},
            "expect_error": err("range_global_locality", variable="Scalar.s"),
            "covers": ["decision_8"],
        },
        {
            "id": "global_scalar_state_halo",
            "kind": "halo_ok",
            **doc_ref("global_scalar_state"),
            "selection": SELECT_ALL,
            "decomposition": dec([axis("x")]),
            "halo": halo(("Scalar.u", "x", 0, 0)),
            "covers": ["halo_report"],
        },
    ]


def selection_cases():
    return [
        {
            "id": "selection_sum",
            "kind": "selection_sum",
            **doc_ref("selection_two_operator"),
            "operators": [
                {"name": "adv", "writes": [NO2, O3], "terms": ADV, "aux": []},
                {"name": "chem", "writes": [NO2, O3], "terms": CHEM, "aux": []},
                {"name": "emis", "writes": [NO2], "terms": EMIS, "aux": [O3]},
            ],
            "contributions": {
                O3: [CHEM, ADV],
                NO2: [CHEM, ADV, EMIS],
            },
            "tolerance": {
                "rule": "abs(sum_k G_k - F) <= rel * sum_k abs(G_k), elementwise",
                "rel": 1e-14,
            },
            "covers": ["selection"],
        },
        {
            "id": "selection_writes_incomplete",
            "kind": "selection_error",
            **doc_ref("selection_two_operator"),
            "selection": {"writes": [O3], "terms": CHEM},
            "expect_error": err("range_selection_writes_incomplete", variable=NO2),
            "covers": ["selection"],
        },
        {
            "id": "selection_terms_unmatched_write",
            "kind": "selection_ok",
            **doc_ref("selection_two_operator"),
            "selection": {"writes": [NO2, O3], "terms": EMIS},
            "zero_rows": [O3],
            "aux": [],
            "covers": ["selection"],
        },
    ]


def lane_cases():
    rng = random.Random(540)
    out = []
    # Pointwise: every cell of the 6 x 5 x 4 grid.
    cells = [[i, j, k] for k in range(1, 5) for j in range(1, 6) for i in range(1, 7)]
    perm = cells[:]
    rng.shuffle(perm)
    cap = 64
    batches = [
        {"id": "permutation_1", "cells": perm[:cap], "n": cap},
        {
            "id": "permutation_2",
            "cells": perm[cap:] + [perm[cap]] * (2 * cap - len(perm)),
            "n": len(perm) - cap,
        },
    ]
    real = [rng.choice(cells) for _ in range(17)]
    real += [real[3], real[3], real[10]]
    dup = real + [real[0]] * 4
    batches.append(
        {"id": "duplicates_and_padding", "cells": dup + [dup[0]] * (cap - len(dup)), "n": len(dup)}
    )
    out.append(
        {
            "id": "lanes_pointwise",
            "kind": "lanes",
            **doc_ref("lanes_pointwise"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["lon", "lat", "lev"],
            "capacity": cap,
            "batches": batches,
            "negative_control": {"batch": "permutation_1", "swap_lanes": [1, 2]},
            "covers": [
                "lanes",
                "index_derived_reads",
                "level_gate",
                "state_free_observed",
                "array_parameter_affine_read",
            ],
        }
    )
    # Columns: every (lon, lat) column of the 5 x 4 x 6 grid.
    cols = [[i, j] for j in range(1, 5) for i in range(1, 6)]
    perm = cols[:]
    rng.shuffle(perm)
    cap = 8
    batches = [
        {
            "id": f"permutation_{b + 1}",
            "cells": (perm[b * cap : (b + 1) * cap] + [perm[b * cap]] * cap)[:cap],
            "n": len(perm[b * cap : (b + 1) * cap]),
        }
        for b in range(3)
    ]
    real = [rng.choice(cols) for _ in range(4)] + [cols[7], cols[7]]
    batches.append(
        {"id": "duplicates_and_padding", "cells": real + [real[0]] * (cap - len(real)), "n": cap}
    )
    out.append(
        {
            "id": "lanes_column",
            "kind": "lanes",
            **doc_ref("lanes_column"),
            "selection": SELECT_ALL,
            "lane_kind": "columns",
            "lane_sets": ["lon", "lat"],
            "capacity": cap,
            "batches": batches,
            "negative_control": {"batch": "permutation_1", "swap_lanes": [1, 2]},
            "covers": ["lanes", "column", "index_derived_reads"],
        }
    )
    # A makearray region one cell thick along a lane set (a surface-only
    # coefficient): lanes at every level, the surface among them, in one
    # batch and in a short padded one. Its own generator, so the cases above
    # keep their cells.
    srng = random.Random(541)
    cells = [[i, j, k] for k in range(1, 5) for j in range(1, 6) for i in range(1, 7)]
    perm = cells[:]
    srng.shuffle(perm)
    cap = 16
    out.append(
        {
            "id": "lanes_surface_region",
            "kind": "lanes",
            **doc_ref("lanes_surface_region"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["lon", "lat", "lev"],
            "capacity": cap,
            "batches": [
                {"id": "mixed_levels", "cells": perm[:cap], "n": cap},
                {
                    "id": "mixed_levels_padded",
                    "cells": perm[cap : cap + 11] + [perm[cap]] * (cap - 11),
                    "n": 11,
                },
            ],
            "negative_control": {"batch": "mixed_levels", "swap_lanes": [1, 2]},
            "covers": ["lanes", "makearray_region_along_lane_set"],
        }
    )
    # Two makearrays of many regions, cut along both lane sets, with
    # overlaps, a hole, regions that differ only in their numbers and regions
    # of several expressions: every cell, in batches of any mixture of regions.
    rrng = random.Random(1150)
    cells = [[i, k] for k in range(1, 4) for i in range(1, 13)]
    rrng.shuffle(cells)
    out.append(
        {
            "id": "lanes_makearray_many_regions",
            "kind": "lanes",
            **doc_ref("lanes_makearray_many_regions"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["lon", "lev"],
            "capacity": 14,
            "batches": [
                {"id": "mixed_1", "cells": cells[:14], "n": 14},
                {"id": "mixed_2", "cells": cells[14:28], "n": 14},
                {"id": "mixed_padded", "cells": cells[28:] + [cells[28]] * 6, "n": 8},
            ],
            "negative_control": {"batch": "mixed_1", "swap_lanes": [1, 2]},
            "covers": ["lanes", "makearray_many_regions"],
        }
    )
    # A scalar observed that depends on t, read by an initial condition
    # through another observed: the lane program reads it per lane and has
    # no initial condition. The same cells as the case above.
    out.append(
        {
            "id": "lanes_time_observed_ic",
            "kind": "lanes",
            **doc_ref("lanes_time_observed_ic"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["lon", "lat", "lev"],
            "capacity": cap,
            "batches": [{"id": "mixed_levels", "cells": perm[:cap], "n": cap}],
            "negative_control": {"batch": "mixed_levels", "swap_lanes": [1, 2]},
            "covers": ["lanes", "time_observed_read_by_ic"],
        }
    )
    # A whole-domain state-free observed of the data (no lane computes it
    # from its own cell) and an array observed of t that reads it, both read
    # by the state equation: the lane program gathers the first per lane and
    # computes the second per lane. The same cells as the cases above.
    out.append(
        {
            "id": "lanes_data_and_time_observeds",
            "kind": "lanes",
            **doc_ref("lanes_data_and_time_observeds"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["lon", "lat", "lev"],
            "capacity": cap,
            "batches": [
                {"id": "mixed_levels", "cells": perm[:cap], "n": cap},
                {
                    "id": "mixed_levels_padded",
                    "cells": perm[cap : cap + 11] + [perm[cap]] * (cap - 11),
                    "n": 11,
                },
            ],
            "negative_control": {"batch": "mixed_levels", "swap_lanes": [1, 2]},
            "covers": ["lanes", "state_free_observed", "time_observed_per_lane"],
        }
    )
    # An observed of t defined by an array faq whose `args` list only its
    # operand arrays: computed per lane, in a batch whose lanes are each at
    # their own time (`times`, one per lane; the harness compares lane l with
    # the whole-domain program at times[l]) and in one at t = 0.
    out.append(
        {
            "id": "lanes_args_operand_list",
            "kind": "lanes",
            **doc_ref("lanes_args_operand_list"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["lon", "lat", "lev"],
            "capacity": cap,
            "batches": [
                {
                    "id": "mixed_times",
                    "cells": perm[:cap],
                    "n": cap,
                    "times": [0.25 * k + (0.5 if k % 3 == 0 else 0.0) for k in range(cap)],
                },
                {"id": "one_time", "cells": perm[cap : 2 * cap], "n": cap},
            ],
            "negative_control": {"batch": "one_time", "swap_lanes": [1, 2]},
            "covers": ["lanes", "faq_args_operand_list", "per_lane_times"],
        }
    )
    # Forcing data feeding a pointwise operator: a whole-domain contraction of a
    # forcing array (forcing only) read at a computed subscript, and forcing
    # arrays pre-gathered per lane at an affine and a non-affine subscript.
    # Several batches through one workspace, so a value memoized for one batch
    # and stale for the next would show. Its own generator, so the cases
    # above keep their cells.
    frng = random.Random(542)
    cells = [[i, j, k] for k in range(1, 5) for j in range(1, 6) for i in range(1, 7)]
    perm = cells[:]
    frng.shuffle(perm)
    cap = 16
    out.append(
        {
            "id": "lanes_forcing_contraction",
            "kind": "lanes",
            **doc_ref("lanes_forcing_contraction"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["lon", "lat", "lev"],
            "capacity": cap,
            "batches": [
                {"id": "batch_1", "cells": perm[:cap], "n": cap},
                {"id": "batch_2", "cells": perm[cap : 2 * cap], "n": cap},
                {
                    "id": "batch_3_padded",
                    "cells": perm[2 * cap : 2 * cap + 7] + [perm[2 * cap]] * (cap - 7),
                    "n": 7,
                },
            ],
            "negative_control": {"batch": "batch_2", "swap_lanes": [1, 2]},
            "covers": ["lanes", "forcing_only_contraction", "pre_gathered_computed_subscript"],
        }
    )
    # Shape-less elementwise observeds whose operands' axes come in other
    # orders, or are a subset on a trailing axis, align by index-set name in
    # the whole-domain program and in the lane program alike: at one time and
    # at a time per lane. Its own generator, so the cases above keep theirs.
    erng = random.Random(816)
    cells = [[i, j] for j in range(1, 4) for i in range(1, 5)]
    perm = cells[:]
    erng.shuffle(perm)
    cap = 8
    out.append(
        {
            "id": "lanes_elementwise_by_name",
            "kind": "lanes",
            **doc_ref("lanes_elementwise_by_name"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["lon", "lat"],
            "capacity": cap,
            "batches": [
                {"id": "one_time", "cells": perm[:cap], "n": cap},
                {
                    "id": "one_time_padded",
                    "cells": perm[cap:] + [perm[cap]] * (2 * cap - len(perm)),
                    "n": len(perm) - cap,
                },
                {
                    "id": "mixed_times",
                    "cells": perm[cap:] + perm[: 2 * cap - len(perm)],
                    "n": cap,
                    "times": [0.3 * k + (0.5 if k % 2 else 0.0) for k in range(cap)],
                },
            ],
            "negative_control": {"batch": "one_time", "swap_lanes": [1, 2]},
            "covers": ["lanes", "elementwise_alignment_by_name", "per_lane_times"],
        }
    )
    # Observeds of t that read other cells of the lane set have no lane form:
    # the lane program computes them over the whole domain once per call, so a
    # call at one time (`t = 0`, or every lane at one time) equals the
    # whole-domain program and a call at mixed times is refused naming them.
    out.append(
        {
            "id": "lanes_time_observed_whole_domain",
            "kind": "lanes",
            **doc_ref("lanes_time_observed_whole_domain"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["x"],
            "capacity": 4,
            "batches": [
                {"id": "one_time", "cells": [[4], [1], [5], [2]], "n": 4},
                {"id": "one_time_padded", "cells": [[3], [5], [3], [3]], "n": 2},
                {
                    "id": "every_lane_at_one_time",
                    "cells": [[2], [3], [1], [4]],
                    "n": 4,
                    "times": [0.75] * 4,
                },
                {
                    "id": "mixed_times",
                    "cells": [[2], [3], [1], [4]],
                    "n": 4,
                    "times": [0.25, 0.75, 0.75, 1.5],
                    "expect_mixed_times": ["M.p", "M.q"],
                },
            ],
            "negative_control": {"batch": "one_time", "swap_lanes": [1, 2]},
            "covers": ["lanes", "time_observed_whole_domain", "mixed_times_refused"],
        }
    )
    # A model of 0-d states: cells lanes over no index set (`cells` has no
    # rows), each lane the whole model, at one time and at a time per lane.
    # Every lane holds the same global state, so there is no negative control
    # (swapping two lanes changes nothing).
    out.append(
        {
            "id": "lanes_scalar_model",
            "kind": "lanes",
            **doc_ref("lanes_scalar_model"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": [],
            "capacity": 4,
            "batches": [
                {"id": "one_time", "cells": [[]] * 4, "n": 4},
                {"id": "one_time_padded", "cells": [[]] * 4, "n": 2},
                {
                    "id": "mixed_times",
                    "cells": [[]] * 4,
                    "n": 4,
                    "times": [0.0, 0.4, 1.3, 0.7],
                },
            ],
            "covers": ["lanes", "lanes_over_no_index_set", "per_lane_times"],
        }
    )
    # Column lanes over one level each (the other axes whole per lane) of
    # three rule shapes: a select between an observed of the state and zero by an array
    # parameter, a makearray whose later region overwrites part of the first
    # with an array faq of a shape-less observed, and a recurrence folding
    # along an axis that is not the lane set, which each lane runs over its
    # own cells. Levels repeat, and a short batch is padded.
    for case_id, cover in (
        ("lanes_select", "select_on_array_parameter"),
        ("lanes_makearray_overwrite", "makearray_region_overwrite"),
        ("lanes_recurrence_other_axis", "recurrence_along_other_axis"),
    ):
        out.append(
            {
                "id": case_id,
                "kind": "lanes",
                **doc_ref(case_id),
                "selection": SELECT_ALL,
                "lane_kind": "columns",
                "lane_sets": ["lev"],
                "capacity": 4,
                "batches": [
                    {"id": "levels", "cells": [[4], [1], [5], [1]], "n": 4},
                    {"id": "levels_padded", "cells": [[2], [3], [2], [2]], "n": 2},
                ],
                "negative_control": {"batch": "levels", "swap_lanes": [1, 2]},
                "covers": ["lanes", cover],
            }
        )
    # A makearray region value that leaves out its region's axes of one cell
    # (esm-spec 4.3.2), the form EarthSciASTDiff writes for a Jacobian band
    # over an index set of one cell: the axis of one cell inside each lane
    # (lanes over lev), the same axis as a lane set of one cell (lanes over
    # lev and it), and a region one level thick inside lanes that run over
    # every level, which must read the value at that level alone. The
    # elementwise pair reads the state at the one cell through an elementwise
    # operation and through an array faq read at a fixed element.
    for case_id, doc, sets, batches in (
        (
            "lanes_makearray_one_cell_axis",
            "lanes_makearray_one_cell_set",
            ["lev"],
            [
                {"id": "levels", "cells": [[4], [1], [5], [2]], "n": 4},
                {"id": "levels_padded", "cells": [[3], [5], [3], [3]], "n": 2},
            ],
        ),
        (
            "lanes_makearray_one_cell_lane_set",
            "lanes_makearray_one_cell_set",
            ["lev", "one"],
            [
                {"id": "levels", "cells": [[4, 1], [1, 1], [5, 1], [2, 1]], "n": 4},
                {"id": "levels_padded", "cells": [[3, 1], [5, 1], [3, 1], [3, 1]], "n": 2},
            ],
        ),
        (
            "lanes_makearray_one_cell_elementwise_axis",
            "lanes_makearray_one_cell_elementwise",
            ["lev"],
            [{"id": "levels", "cells": [[4], [1], [5], [2]], "n": 4}],
        ),
        (
            "lanes_makearray_one_cell_elementwise_lane_set",
            "lanes_makearray_one_cell_elementwise",
            ["lev", "one"],
            [{"id": "levels", "cells": [[4, 1], [1, 1], [5, 1], [2, 1]], "n": 4}],
        ),
        (
            "lanes_makearray_one_level_region",
            "lanes_makearray_one_level_region",
            ["bin"],
            [
                {"id": "bins", "cells": [[3], [1], [2], [1]], "n": 4},
                {"id": "bins_padded", "cells": [[2], [3], [2], [2]], "n": 2},
            ],
        ),
    ):
        out.append(
            {
                "id": case_id,
                "kind": "lanes",
                **doc_ref(doc),
                "selection": SELECT_ALL,
                "lane_kind": "columns",
                "lane_sets": sets,
                "capacity": 4,
                "batches": batches,
                "negative_control": {"batch": batches[0]["id"], "swap_lanes": [1, 2]},
                "covers": ["lanes", "makearray_region_value_without_one_cell_axes"],
            }
        )
    # A read at one element of an elementwise operation over the states
    # (`index(a a + c0 b + 1, i, j)`), read by cells lanes over both sets and
    # by column lanes over one: each array operand is read at the lane's
    # element and the scalar one as it is.
    out.append(
        {
            "id": "lanes_index_elementwise_cells",
            "kind": "lanes",
            **doc_ref("lanes_index_elementwise"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["lon", "lev"],
            "capacity": 8,
            "batches": [
                {
                    "id": "permutation",
                    "cells": [[3, 2], [1, 1], [4, 3], [2, 2], [1, 3], [4, 1], [2, 1], [3, 3]],
                    "n": 8,
                },
                {
                    "id": "padded",
                    "cells": [[2, 3], [4, 2], [1, 2], [3, 1]] + [[2, 3]] * 4,
                    "n": 4,
                },
            ],
            "negative_control": {"batch": "permutation", "swap_lanes": [1, 2]},
            "covers": ["lanes", "index_of_elementwise_operation"],
        }
    )
    out.append(
        {
            "id": "lanes_index_elementwise_columns",
            "kind": "lanes",
            **doc_ref("lanes_index_elementwise"),
            "selection": SELECT_ALL,
            "lane_kind": "columns",
            "lane_sets": ["lon"],
            "capacity": 4,
            "batches": [
                {"id": "permutation", "cells": [[3], [1], [4], [2]], "n": 4},
                {"id": "padded", "cells": [[2], [4], [2], [2]], "n": 2},
            ],
            "negative_control": {"batch": "permutation", "swap_lanes": [1, 2]},
            "covers": ["lanes", "index_of_elementwise_operation"],
        }
    )
    # A lane program over an operator that reads a neighbour is refused.
    out.append(
        {
            "id": "lanes_refuse_stencil",
            "kind": "lanes_error",
            **doc_ref("stencil_1d_centered"),
            "selection": SELECT_ALL,
            "lane_kind": "cells",
            "lane_sets": ["x"],
            "capacity": 4,
            "expect_error": err("compiler_refused_rule"),
            "covers": ["lanes"],
        }
    )
    # So is one that reads a fixed cell of a lane set of more than one cell.
    out.append(
        {
            "id": "lanes_refuse_fixed_cell",
            "kind": "lanes_error",
            **doc_ref("lanes_refuse_fixed_cell"),
            "selection": SELECT_ALL,
            "lane_kind": "columns",
            "lane_sets": ["lev", "two"],
            "capacity": 4,
            "expect_error": err("compiler_refused_rule"),
            "covers": ["lanes", "makearray_region_value_without_one_cell_axes"],
        }
    )
    return out


def share_batch(id, cells, capacity, given, **more):
    """`cells` padded to `capacity` with the last, and each given state's value per lane."""
    n = len(cells)
    return {
        "id": id,
        "capacity": capacity,
        "cells": cells + [cells[-1]] * (capacity - n),
        "n": n,
        "given": {name: [f(lane) for lane in range(capacity)] for name, f in given.items()},
        **more,
    }


def one_component(name, writes):
    return {"writes": [f"{name}.{v}" for v in writes], "terms": [{"component": name}]}


def share_cases():
    """Lanes of operators with 0-d states: shares of a total."""
    rng = random.Random(1343)
    out = []
    for doc, model, kind, sets, grid, totals, left_out in (
        (
            "lanes_shares",
            "Shares",
            "cells",
            ["lon", "lat"],
            [[i, j] for j in range(1, 4) for i in range(1, 5)],
            [
                "plain",
                "literal_ranges",
                "filtered",
                "inner_sum",
                "inner_filtered",
                "scaled",
                "summed",
                "chosen",
                "timed",
                "fed",
                "through_observed",
                "mean",
            ],
            ["unused"],
        ),
        (
            "lanes_shares_columns",
            "Columns",
            "columns",
            ["lon"],
            [[i] for i in range(1, 5)],
            ["burden", "surface"],
            [],
        ),
        (
            "lanes_shares_own_axes",
            "Own",
            "cells",
            ["lon", "lat"],
            [[i, j] for j in range(1, 4) for i in range(1, 4)],
            ["total", "factor", "paced", "paired", "parameter_sum"],
            [],
        ),
    ):
        w = f"{model}.w"

        def given(f, fed=(f"{model}.fed",) if "fed" in totals else ()):
            return {w: f, **{name: lambda lane: 2.0 * f(lane) - 0.25 for name in fed}}

        n = len(grid)
        mixed = rng.sample(grid, n)[: n - 1]
        out.append(
            {
                "id": doc,
                "kind": "lanes_shares",
                **doc_ref(doc),
                "selection": SELECT_ALL,
                "lane_kind": kind,
                "lane_sets": sets,
                "shares": {f"{model}.{name}": f"{model}.{name}_term" for name in totals},
                "left_out": [f"{model}.{name}" for name in left_out],
                "batches": [
                    share_batch("one_lane", [grid[1]], 1, given(lambda lane: 0.75)),
                    share_batch("every_cell", grid, n, given(lambda lane: 0.75), every_cell=True),
                    share_batch(
                        "every_cell_padded", grid, 67, given(lambda lane: 1.25), every_cell=True
                    ),
                    share_batch("permuted", mixed, n, given(lambda lane: 1.25)),
                    share_batch("value_per_lane", mixed, n, given(lambda lane: 0.5 + 0.125 * lane)),
                    share_batch(
                        "value_and_time_per_lane",
                        mixed + mixed,
                        3 * n,
                        given(lambda lane: 1.5 - 0.03125 * lane),
                        times=[0.25 * (lane % 7) for lane in range(3 * n)],
                    ),
                ],
                "covers": ["lanes", "shares_of_a_total"],
            }
        )
    # The 0-d state read, like the array state, is one the operator does not write.
    first = out[0]
    out.append(
        {
            **first,
            "id": "lanes_shares_selected",
            **doc_ref("lanes_shares_operators"),
            "selection": one_component("scaled", ["total", "total_term"]),
            "shares": {"scaled.total": "scaled.total_term"},
            "left_out": [],
            "batches": [
                {**b, "given": {"Grid.w": b["given"]["Shares.w"]}} for b in first["batches"]
            ],
        }
    )
    for name, code in (
        ("constant_added", "range_box_invalid"),
        ("state_added", "range_box_invalid"),
        ("maximum", "range_box_invalid"),
        ("one_lane_set", "range_box_invalid"),
        ("part_of_a_lane_set", "range_box_invalid"),
        ("product_of_totals", "range_box_invalid"),
        ("divided_by_total", "range_box_invalid"),
        ("varying_divisor", "range_box_invalid"),
        ("function_of_total", "range_box_invalid"),
        ("condition_on_total", "range_box_invalid"),
        ("own_decay", "range_box_invalid"),
        ("other_cell", "compiler_refused_rule"),
    ):
        out.append(
            {
                "id": f"lanes_shares_refuse_{name}",
                "kind": "lanes_shares_error",
                **doc_ref("lanes_shares_operators"),
                "selection": one_component(name, ["total"]),
                "lane_kind": "cells",
                "lane_sets": ["lon", "lat"],
                "capacity": 4,
                "expect_error": err(code, variable=f"{name}.total"),
                "covers": ["lanes", "shares_of_a_total"],
            }
        )
    return out + array_share_cases()


def own(lane_set, offset=0):
    """A position at the lane's own index along `lane_set`, plus `offset`."""
    return {"kind": "cell", "lane_set": lane_set, "offset": offset}


def fixed(index):
    return {"kind": "fixed", "offset": index}


def free(offset=0):
    return {"kind": "free", "offset": offset}


def block(*positions, extents=()):
    return {"positions": list(positions), "extents": list(extents)}


def array_share_cases():
    """Lanes of operators with array states that do not fit them: a cell's
    contributions to an array total."""
    out = []
    lon, lat = own("lon"), own("lat")
    for doc, model, kind, grid, one_cell, own_cell, shares in (
        (
            "lanes_array_shares",
            "Shares",
            "cells",
            [[i, j] for j in range(1, 4) for i in range(1, 5)],
            [[2, 3], [4, 1], [1, 2]],
            ["scale"],
            {
                "total": [block()],
                "along_lon": [block(lon)],
                "other_order": [block(free(), lat, lon, extents=[2])],
                "own_scale": [block(lon)],
                "scaled": [block(lat)],
                "written_at_loops": [block(lon)],
                "bins": [block(free(), lon, extents=[2])],
                "records": [block(fixed(1), lat, lon), block(fixed(2), lat, lon)],
                "shifted": [block(own("lon", 2))],
                "twice": [block(fixed(2), lat), block(free(), lat, extents=[2])],
                "through_observed": [block(lat)],
                "filtered": [block(lon)],
                "by_record": [block(fixed(2), lon), block(fixed(1), lon)],
            },
        ),
        (
            "lanes_array_shares_columns",
            "Columns",
            "columns",
            [[i, j] for j in range(1, 3) for i in range(1, 4)],
            [[2, 2], [3, 1]],
            [],
            {
                "profile": [block(free(), extents=[4])],
                "section": [block(free(), lat, extents=[4])],
                "below": [block(free(1), extents=[4])],
                "burden": [block(lon)],
            },
        ),
    ):
        out.append(
            {
                "id": doc,
                "kind": "lanes_array_shares",
                **doc_ref(doc),
                "selection": SELECT_ALL,
                "lane_kind": kind,
                "lane_sets": ["lon", "lat"],
                "cells": grid,
                "capacities": [1, 3, 8, 67],
                "one_cell": {"variable": f"{model}.u", "cells": one_cell},
                "own_cell": [f"{model}.{name}" for name in own_cell],
                "shares": {f"{model}.{name}": blocks for name, blocks in shares.items()},
                "covers": ["lanes", "shares_of_a_total", "shares_of_an_array_total"],
            }
        )
    for name, code in (
        ("constant_added", "range_box_invalid"),
        ("maximum", "range_box_invalid"),
        ("position_from_data", "range_box_invalid"),
        ("partly_replaced", "range_box_invalid"),
        ("diagonal", "range_box_invalid"),
        ("own_decay", "range_box_invalid"),
        ("product_of_totals", "range_box_invalid"),
        ("same_everywhere", "compiler_refused_rule"),
    ):
        out.append(
            {
                "id": f"lanes_array_shares_refuse_{name}",
                "kind": "lanes_shares_error",
                **doc_ref("lanes_array_shares_operators"),
                "selection": one_component(name, ["total"]),
                "lane_kind": "cells",
                "lane_sets": ["lon", "lat"],
                "capacity": 4,
                "expect_error": err(code, variable=f"{name}.total"),
                "covers": ["lanes", "shares_of_an_array_total"],
            }
        )
    return out


# What one element of each output of fixtures/element_reads.esm reads,
# from the equations alone: per output, (what it covers, the output's extents,
# the elements read at one output index per variable, whether they are exactly
# those). "every" is every element of a variable.
N, NY = 8, 3
NEIGHBOURS = [[3, 8], [1, 5], [7, 7], [2, 6], [8, 1], [4, 3], [5, 2], [6, 4]]


def inside(*at):
    """The positions of `at` on the axis; one outside it reads the zero ghost."""
    return [[g] for g in sorted(set(at)) if 1 <= g <= N]


def region_reads(i):
    # The later regions overwrite the first: [3, N - 1], then [1, 1].
    if i == 1:
        return {"u": [[N]]}
    if 3 <= i <= N - 1:
        return {"u": inside(i - 1, i + 1)}
    return {"v": inside(i)}


ELEMENT_READS = [
    # min(i+k, N) bounds the window within u. Only the second reduction
    # exceeds the per-subscript combination limit.
    ("window64", (N,), lambda i: {"u": [[j] for j in range(min(i + 1, N), N + 1)]}, True, "window"),
    ("window65", (N,), lambda i: {"u": "every"}, False, "window"),
    # F[i + 1] - F[i], F[j] of u[j - 2] and u[j]; F[N + 1] is a zero ghost.
    (
        "observed",
        (N,),
        lambda i: {"u": inside(*(j - k for [j] in inside(i, i + 1) for k in (0, 2)))},
        True,
        "observed",
    ),
    (
        "recurrence",
        (N,),
        lambda i: {"u": "every", "v": inside(i)},
        False,
        "recurrence",
    ),
    (
        "template",
        (N,),
        lambda i: {
            "u": inside(i - 1, i, min(i + 1, N)),
            "v": inside(i, min(i + 1, N), min(i + 1, N) - 1),
        },
        True,
        "template_reference",
    ),
    ("region", (N,), region_reads, True, "makearray_region"),
    ("clamp", (N,), lambda i: {"u": inside(min(i + 1, N)), "v": inside(i)}, True, "clamp"),
    ("wrap", (N,), lambda i: {"u": inside(N if i == 1 else i - 1, i)}, True, "explicit_wrap"),
    ("table", (N,), lambda i: {"u": inside(*NEIGHBOURS[i - 1])}, True, "neighbour_table"),
    (
        "data",
        (N,),
        lambda i: {"u": "every", "v": inside(i), "w": [[min(i + 1, N), 2]]},
        False,
        "data_dependent_subscript",
    ),
    (
        "branch",
        (N,),
        lambda i: {"u": inside(i, N + 1 - i), "v": inside(i)},
        True,
        "both_arms",
    ),
    (
        "static_branch",
        (N,),
        lambda i: {"u": inside(i), "v": inside(i)},
        False,
        "both_arms",
    ),
    ("parameter", (N,), lambda i: {"c": inside(min(i + 1, N)), "u": inside(i)}, True, "parameter"),
    (
        "contraction",
        (N,),
        lambda i: {"w": [[i, j] for j in range(1, NY + 1)], "s": [[]]},
        True,
        "contraction",
    ),
    (
        "diagonal",
        (N,),
        lambda i: {
            "w": [[k, j] for j in range(1, NY + 1) for k in range(1, NY + 1)],
            "u": inside(i),
        },
        False,
        "contraction",
    ),
    (
        "plane",
        (N, NY),
        lambda i, j: {"w": [[i, max(j - 1, 1)]], "u": inside(i)},
        True,
        "clamp",
    ),
    # T[y, x] = w[x, y] + u[x] through one reference, aligned by name.
    (
        "permuted",
        (N, NY),
        lambda i, j: {
            "w": [[min(i + 1, N), j]],
            "u": inside(min(i + 1, N)),
        },
        True,
        "reference_axes_by_name",
    ),
]


def element_read_cases():
    out = []
    for name, extent, reads, exact, covers in ELEMENT_READS:
        cells = [[i] for i in range(1, extent[0] + 1)]
        for n in extent[1:]:
            cells = [[*c, j] for j in range(1, n + 1) for c in cells]
        out.append(
            {
                "id": f"element_reads_{name}",
                "kind": "element_reads",
                **doc_ref("element_reads"),
                "selection": SELECT_ALL,
                "output": f"Reads.{name}",
                "sets": ["x", "y"][: len(extent)],
                "exact": exact,
                "cells": [
                    {
                        "cell": c,
                        "reads": {f"Reads.{v}": at for v, at in sorted(reads(*c).items())},
                    }
                    for c in cells
                ],
                "covers": ["element_reads", covers],
            }
        )
    # The work follows the lengths of the axes, not the number of cells: the
    # first two grids have equal NX + NY and 256 against 112 cells, the third
    # twice the first's NX + NY and four times its cells.
    out.append(
        {
            "id": "element_reads_cost",
            "kind": "element_reads_cost",
            **doc_ref("element_reads_cost"),
            "selection": SELECT_ALL,
            "grids": [
                {"NX": 16, "NY": 16, "work": 1},
                {"NX": 4, "NY": 28, "work": 1},
                {"NX": 32, "NY": 32, "work": 2},
            ],
            "covers": ["element_reads", "cost"],
        }
    )
    return out


def build():
    cases = (
        tile_cases()
        + box_cases()
        + refusal_cases()
        + selection_cases()
        + lane_cases()
        + element_read_cases()
    )
    return {
        "category": "range_restricted_rhs",
        "version": "1.0",
        "description": (
            "Range-restricted, operator-restricted right-hand sides (issue #540): operator "
            "selection by per-term provenance, tiles of a horizontal decomposition reading "
            "halo cells from an extended local array, and lanes over a run-time list of "
            "cells or columns. Every comparison is against the same binding's whole-domain "
            "evaluation of the same selected program under the same compiler, BITWISE where "
            "`compilers` says so. Generated by scripts/gen-range-restricted-rhs-manifest.py."
        ),
        "spec": [
            "API_SPEC.md §5.8 (Range-restricted right-hand sides)",
            "CONFORMANCE_SPEC.md §5.50",
        ],
        "compiler": "native",
        "bindings_required": ["julia", "rust", "python"],
        "compilers": {
            "native": {"bindings_required": ["julia", "rust"], "comparison": "bitwise"},
            "jax": {
                "bindings_required": ["python"],
                "comparison": "the tolerance classes of CONFORMANCE_SPEC §5.38.2, relative to the largest magnitude of each field",
            },
        },
        # Whether the binding computes an observed of the time that has no lane form over
        # the whole domain, once per call: then it refuses a batch at mixed times.
        "whole_domain_time_fill": {"julia": True, "rust": True, "python": False},
        "scope_excluded": {
            "python": {
                "compilers": ["interpreter", "native", "sympy"],
                "reason": "Only the jax compiler has programs (API_SPEC §5.8); under the others every entry point raises compiler_unavailable, which the binding's test asserts.",
            },
            "typescript": "No simulator (API_SPEC §3, capability profiles).",
            "go": "No simulator (API_SPEC §3, capability profiles).",
        },
        "state": {
            "generator": "hash01",
            "value": "0.5 + h(v, k)",
            "h": (
                "x = (fnv1a32(v) + 0x9e3779b1 * k) mod 2^32; x ^= x >> 16; "
                "x = (x * 0x85ebca6b) mod 2^32; x ^= x >> 13; "
                "x = (x * 0xc2b2ae35) mod 2^32; x ^= x >> 16; h = x / 2^32"
            ),
            "v": 'the flattened variable name, UTF-8 (e.g. "Chain.u")',
            "k": (
                "the 1-based column-major linear index of the element over the "
                "variable's full declared shape (1 for a 0-d state)"
            ),
            "fnv1a32": "FNV-1a, 32-bit: offset basis 0x811c9dc5, prime 0x01000193",
            "parameters": "document defaults",
            "t": 0.0,
        },
        "fills": {"dead_halo": "NaN", "du_prefill": "NaN"},
        "cases": cases,
        "share_cases": {
            "bindings_required": ["julia", "rust"],
            "scope_excluded": {
                "python": 'No lanes of an operator with 0-d states (API_SPEC §5.8, "Shares of a total").'
            },
            "sum_tolerance": {"rel": 1e-14},
            "cases": share_cases(),
        },
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--check", action="store_true")
    args = ap.parse_args()
    text = json.dumps(build(), indent=1) + "\n"
    if args.check:
        cur = open(MANIFEST).read() if os.path.exists(MANIFEST) else ""
        if cur != text:
            print(f"{MANIFEST} is stale; rerun without --check", file=sys.stderr)
            return 1
        return 0
    with open(MANIFEST, "w") as f:
        f.write(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())

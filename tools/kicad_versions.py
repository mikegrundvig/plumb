"""What differs between KiCad 9 and KiCad 10 in the pcbnew calls these scripts
make, in one place. Everything else they call is the same in both (checked
name by name against 9.0.8 and 10.0.8, 2026-12-03).

  - vias: KiCad 10 tells a blind via (it reaches an outer layer) from a buried
    one; KiCad 9 has one kind for both.
  - a rule area that keeps zone fills out: the question has another name.
  - the board's outline: KiCad 10 can make one up round the board's contents
    where none is drawn; KiCad 9 cannot, and says there is none.
"""
import pcbnew

# KiCad 9: both are its one "blind/buried" kind
VIATYPE_BLIND = getattr(pcbnew, "VIATYPE_BLIND", getattr(pcbnew, "VIATYPE_BLIND_BURIED", None))
VIATYPE_BURIED = getattr(pcbnew, "VIATYPE_BURIED", getattr(pcbnew, "VIATYPE_BLIND_BURIED", None))

# a via's kind as KiCad's own custom rules name it (A.Via_Type == '...')
if hasattr(pcbnew, "VIATYPE_BLIND"):
    VIA_TYPE = {pcbnew.VIATYPE_THROUGH: "Through", pcbnew.VIATYPE_BLIND: "Blind",
                pcbnew.VIATYPE_BURIED: "Buried", pcbnew.VIATYPE_MICROVIA: "Micro"}
else:
    VIA_TYPE = {pcbnew.VIATYPE_THROUGH: "Through", pcbnew.VIATYPE_BLIND_BURIED: "Blind/buried",
                pcbnew.VIATYPE_MICROVIA: "Micro"}

_INFERS = "aInferOutlineIfNecessary" in pcbnew.BOARD.GetBoardPolygonOutlines.__code__.co_varnames


def board_outline(board, outline, infer):
    """Fill `outline` with the board's outline; False when it has none. `infer`:
    one made up round the board's contents will do (KiCad 10 only)."""
    if _INFERS:
        return board.GetBoardPolygonOutlines(outline, infer)
    return board.GetBoardPolygonOutlines(outline)


def no_zone_fills(area):
    """Whether a rule area keeps zone fills out."""
    if hasattr(area, "GetDoNotAllowZoneFills"):
        return bool(area.GetDoNotAllowZoneFills())
    return bool(area.GetDoNotAllowCopperPour())

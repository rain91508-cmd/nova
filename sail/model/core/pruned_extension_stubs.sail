// =======================================================================================
// Nova-authored prune stubs (no licence claim; Nova licence unchosen).
//
// The instruction/CSR modules for the extensions below were physically
// deleted in the Nova prune (see sail/PATCHES.md), but kept core/sys code
// still queries currentlyEnabled() for them, and Sail scattered functions
// must be exhaustive. These clauses reproduce the upstream clause
// expressions verbatim from the pinned upstream modules. With the Nova
// configuration every one of these extensions is unsupported, so each
// clause evaluates to false, matching upstream config-off behavior.
// Enabling any of them in config without restoring its module is
// unsupported: currentlyEnabled would report true with no decode.
// =======================================================================================

function clause currentlyEnabled(Ext_Zvbb) = hartSupports(Ext_Zvbb) & currentlyEnabled(Ext_Zve32x)
function clause currentlyEnabled(Ext_Zvkb) = (hartSupports(Ext_Zvkb) & currentlyEnabled(Ext_Zve32x)) | currentlyEnabled(Ext_Zvbb)
function clause currentlyEnabled(Ext_Zvbc) = hartSupports(Ext_Zvbc) & currentlyEnabled(Ext_Zve64x)
function clause currentlyEnabled(Ext_Zvkg) = hartSupports(Ext_Zvkg) & currentlyEnabled(Ext_Zve32x)
function clause currentlyEnabled(Ext_Zvkned) = hartSupports(Ext_Zvkned) & currentlyEnabled(Ext_Zve32x)
function clause currentlyEnabled(Ext_Zvknha) = hartSupports(Ext_Zvknha) & currentlyEnabled(Ext_Zve32x)
function clause currentlyEnabled(Ext_Zvknhb) = hartSupports(Ext_Zvknhb) & currentlyEnabled(Ext_Zve64x)
function clause currentlyEnabled(Ext_Zvksed) = hartSupports(Ext_Zvksed) & currentlyEnabled(Ext_Zve32x)
function clause currentlyEnabled(Ext_Zvksh) = hartSupports(Ext_Zvksh) & currentlyEnabled(Ext_Zve32x)
function clause currentlyEnabled(Ext_Zfbfmin) = hartSupports(Ext_Zfbfmin) & currentlyEnabled(Ext_F)
function clause currentlyEnabled(Ext_Zvfbfmin) = hartSupports(Ext_Zvfbfmin) & currentlyEnabled(Ext_Zve32f)
function clause currentlyEnabled(Ext_Zvfbfwma) = hartSupports(Ext_Zvfbfwma) & currentlyEnabled(Ext_Zvfbfmin) & currentlyEnabled(Ext_Zfbfmin)
function clause currentlyEnabled(Ext_Zvabd) = hartSupports(Ext_Zvabd) & currentlyEnabled(Ext_Zve32x)
function clause currentlyEnabled(Ext_Zihpm) = hartSupports(Ext_Zihpm) & currentlyEnabled(Ext_Zicsr)
function clause currentlyEnabled(Ext_Sscofpmf) = hartSupports(Ext_Sscofpmf) & currentlyEnabled(Ext_Zihpm)
function clause currentlyEnabled(Ext_Zilx) = hartSupports(Ext_Zilx)
function clause currentlyEnabled(Ext_Zihintntl) = hartSupports(Ext_Zihintntl)
function clause currentlyEnabled(Ext_Zibi) = hartSupports(Ext_Zibi)
function clause currentlyEnabled(Ext_Zawrs) = hartSupports(Ext_Zawrs)
function clause currentlyEnabled(Ext_Ssqosid) = hartSupports(Ext_Ssqosid) & currentlyEnabled(Ext_Zicsr)
function clause currentlyEnabled(Ext_Zicntr) = hartSupports(Ext_Zicntr) & currentlyEnabled(Ext_Zicsr)
function clause currentlyEnabled(Ext_Zihintpause) = hartSupports(Ext_Zihintpause)
function clause currentlyEnabled(Ext_Smcdeleg) = hartSupports(Ext_Smcdeleg) & currentlyEnabled(Ext_Sscsrind)
function clause currentlyEnabled(Ext_Ssccfg) = hartSupports(Ext_Ssccfg) & currentlyEnabled(Ext_Sscsrind)

// Ssqosid config fields were declared in the deleted module; keep the
// declarations so the config schema (and config file) is unchanged.
let rcidlen : range(0, 12) = config extensions.Ssqosid.rcid_length
let mcidlen : range(0, 12) = config extensions.Ssqosid.mcid_length

// CSR name disassembly for deleted modules (upstream clauses verbatim),
// so trace disassembly matches upstream config-off exactly.
mapping clause csr_name_map = 0x14D  <-> "stimecmp"
mapping clause csr_name_map = 0x15D  <-> "stimecmph"
mapping clause csr_name_map = 0x24D  <-> "vstimecmp"
mapping clause csr_name_map = 0x25D  <-> "vstimecmph"
mapping clause csr_name_map = 0x723  <-> "mhpmevent3h"
mapping clause csr_name_map = 0x724  <-> "mhpmevent4h"
mapping clause csr_name_map = 0x725  <-> "mhpmevent5h"
mapping clause csr_name_map = 0x726  <-> "mhpmevent6h"
mapping clause csr_name_map = 0x727  <-> "mhpmevent7h"
mapping clause csr_name_map = 0x728  <-> "mhpmevent8h"
mapping clause csr_name_map = 0x729  <-> "mhpmevent9h"
mapping clause csr_name_map = 0x72A  <-> "mhpmevent10h"
mapping clause csr_name_map = 0x72B  <-> "mhpmevent11h"
mapping clause csr_name_map = 0x72C  <-> "mhpmevent12h"
mapping clause csr_name_map = 0x72D  <-> "mhpmevent13h"
mapping clause csr_name_map = 0x72E  <-> "mhpmevent14h"
mapping clause csr_name_map = 0x72F  <-> "mhpmevent15h"
mapping clause csr_name_map = 0x730  <-> "mhpmevent16h"
mapping clause csr_name_map = 0x731  <-> "mhpmevent17h"
mapping clause csr_name_map = 0x732  <-> "mhpmevent18h"
mapping clause csr_name_map = 0x733  <-> "mhpmevent19h"
mapping clause csr_name_map = 0x734  <-> "mhpmevent20h"
mapping clause csr_name_map = 0x735  <-> "mhpmevent21h"
mapping clause csr_name_map = 0x736  <-> "mhpmevent22h"
mapping clause csr_name_map = 0x737  <-> "mhpmevent23h"
mapping clause csr_name_map = 0x738  <-> "mhpmevent24h"
mapping clause csr_name_map = 0x739  <-> "mhpmevent25h"
mapping clause csr_name_map = 0x73A  <-> "mhpmevent26h"
mapping clause csr_name_map = 0x73B  <-> "mhpmevent27h"
mapping clause csr_name_map = 0x73C  <-> "mhpmevent28h"
mapping clause csr_name_map = 0x73D  <-> "mhpmevent29h"
mapping clause csr_name_map = 0x73E  <-> "mhpmevent30h"
mapping clause csr_name_map = 0x73F  <-> "mhpmevent31h"
mapping clause csr_name_map = 0xDA0  <-> "scountovf"
mapping clause csr_name_map = 0x181  <-> "srmcfg"
mapping clause csr_name_map = 0xC00  <-> "cycle"
mapping clause csr_name_map = 0xC01  <-> "time"
mapping clause csr_name_map = 0xC02  <-> "instret"
mapping clause csr_name_map = 0xC80  <-> "cycleh"
mapping clause csr_name_map = 0xC81  <-> "timeh"
mapping clause csr_name_map = 0xC82  <-> "instreth"
mapping clause csr_name_map = 0xC03  <-> "hpmcounter3"
mapping clause csr_name_map = 0xC04  <-> "hpmcounter4"
mapping clause csr_name_map = 0xC05  <-> "hpmcounter5"
mapping clause csr_name_map = 0xC06  <-> "hpmcounter6"
mapping clause csr_name_map = 0xC07  <-> "hpmcounter7"
mapping clause csr_name_map = 0xC08  <-> "hpmcounter8"
mapping clause csr_name_map = 0xC09  <-> "hpmcounter9"
mapping clause csr_name_map = 0xC0A  <-> "hpmcounter10"
mapping clause csr_name_map = 0xC0B  <-> "hpmcounter11"
mapping clause csr_name_map = 0xC0C  <-> "hpmcounter12"
mapping clause csr_name_map = 0xC0D  <-> "hpmcounter13"
mapping clause csr_name_map = 0xC0E  <-> "hpmcounter14"
mapping clause csr_name_map = 0xC0F  <-> "hpmcounter15"
mapping clause csr_name_map = 0xC10  <-> "hpmcounter16"
mapping clause csr_name_map = 0xC11  <-> "hpmcounter17"
mapping clause csr_name_map = 0xC12  <-> "hpmcounter18"
mapping clause csr_name_map = 0xC13  <-> "hpmcounter19"
mapping clause csr_name_map = 0xC14  <-> "hpmcounter20"
mapping clause csr_name_map = 0xC15  <-> "hpmcounter21"
mapping clause csr_name_map = 0xC16  <-> "hpmcounter22"
mapping clause csr_name_map = 0xC17  <-> "hpmcounter23"
mapping clause csr_name_map = 0xC18  <-> "hpmcounter24"
mapping clause csr_name_map = 0xC19  <-> "hpmcounter25"
mapping clause csr_name_map = 0xC1A  <-> "hpmcounter26"
mapping clause csr_name_map = 0xC1B  <-> "hpmcounter27"
mapping clause csr_name_map = 0xC1C  <-> "hpmcounter28"
mapping clause csr_name_map = 0xC1D  <-> "hpmcounter29"
mapping clause csr_name_map = 0xC1E  <-> "hpmcounter30"
mapping clause csr_name_map = 0xC1F  <-> "hpmcounter31"
mapping clause csr_name_map = 0xC83  <-> "hpmcounter3h"
mapping clause csr_name_map = 0xC84  <-> "hpmcounter4h"
mapping clause csr_name_map = 0xC85  <-> "hpmcounter5h"
mapping clause csr_name_map = 0xC86  <-> "hpmcounter6h"
mapping clause csr_name_map = 0xC87  <-> "hpmcounter7h"
mapping clause csr_name_map = 0xC88  <-> "hpmcounter8h"
mapping clause csr_name_map = 0xC89  <-> "hpmcounter9h"
mapping clause csr_name_map = 0xC8A  <-> "hpmcounter10h"
mapping clause csr_name_map = 0xC8B  <-> "hpmcounter11h"
mapping clause csr_name_map = 0xC8C  <-> "hpmcounter12h"
mapping clause csr_name_map = 0xC8D  <-> "hpmcounter13h"
mapping clause csr_name_map = 0xC8E  <-> "hpmcounter14h"
mapping clause csr_name_map = 0xC8F  <-> "hpmcounter15h"
mapping clause csr_name_map = 0xC90  <-> "hpmcounter16h"
mapping clause csr_name_map = 0xC91  <-> "hpmcounter17h"
mapping clause csr_name_map = 0xC92  <-> "hpmcounter18h"
mapping clause csr_name_map = 0xC93  <-> "hpmcounter19h"
mapping clause csr_name_map = 0xC94  <-> "hpmcounter20h"
mapping clause csr_name_map = 0xC95  <-> "hpmcounter21h"
mapping clause csr_name_map = 0xC96  <-> "hpmcounter22h"
mapping clause csr_name_map = 0xC97  <-> "hpmcounter23h"
mapping clause csr_name_map = 0xC98  <-> "hpmcounter24h"
mapping clause csr_name_map = 0xC99  <-> "hpmcounter25h"
mapping clause csr_name_map = 0xC9A  <-> "hpmcounter26h"
mapping clause csr_name_map = 0xC9B  <-> "hpmcounter27h"
mapping clause csr_name_map = 0xC9C  <-> "hpmcounter28h"
mapping clause csr_name_map = 0xC9D  <-> "hpmcounter29h"
mapping clause csr_name_map = 0xC9E  <-> "hpmcounter30h"
mapping clause csr_name_map = 0xC9F  <-> "hpmcounter31h"

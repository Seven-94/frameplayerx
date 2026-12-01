# MV-HEVC test stream

A two-view MV-HEVC stream for the `mv_hevc` module's tests. The expected
per-view hashes in `src/mv_hevc/tests.rs` are those of the decoded views the
conformance package lists (`MVHEVCS_A.md5`), which come from HTM, the
MV-HEVC reference software.

| File | What it covers | Source |
|---|---|---|
| `MVHEVCS_A.mp4` | 2 views of 1024×768, 48 access units, hierarchical B pictures, inter-view prediction and temporal motion vector prediction; the base view has view ID 1 | ITU-T/JCT-VC MV-HEVC conformance bitstream `MVHEVCS_A_Qualcomm_3` (`MVHEVCS_A.bit`), freely redistributable test material: https://www.itu.int/wftp3/av-arch/jctvc-site/bitstream_exchange/draft_conformance/MV-HEVC/ |

The bitstream is unchanged; FFmpeg 9.1 put it in MP4, as an iPhone's
spatial video is, with the second view's parameter sets in an `lhvC` box:

```bash
ffmpeg -r 25 -i MVHEVCS_A.bit -c copy -bsf:v "setts=dts=N:pts=N:time_base=1/25" \
  -disposition:v:0 multilayer -tag:v hvc1 MVHEVCS_A.mp4
```

A raw bitstream has no timestamps, so these follow decoding order, not
display order.

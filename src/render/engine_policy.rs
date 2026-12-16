#[derive(Debug, Copy, Clone, PartialEq, Eq, Hash)]
pub enum Backend {
    Native,
    Nvenc,
    Qsv,
    Amf,
    Cpu,
}

impl Backend {
    const ALL: [Self; 5] = [Self::Native, Self::Nvenc, Self::Qsv, Self::Amf, Self::Cpu];

    pub fn name(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Nvenc => "nvenc",
            Self::Qsv => "qsv",
            Self::Amf => "amf",
            Self::Cpu => "cpu",
        }
    }

    pub fn codec(self) -> Option<&'static str> {
        match self {
            Self::Native => None,
            Self::Nvenc => Some("h264_nvenc"),
            Self::Qsv => Some("h264_qsv"),
            Self::Amf => Some("h264_amf"),
            Self::Cpu => Some("libx264"),
        }
    }

    fn rank(self) -> usize {
        match self {
            Self::Native => 0,
            Self::Nvenc => 1,
            Self::Qsv => 2,
            Self::Amf => 3,
            Self::Cpu => 4,
        }
    }

    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "native" => Some(Self::Native),
            "nvenc" => Some(Self::Nvenc),
            "qsv" => Some(Self::Qsv),
            "amf" => Some(Self::Amf),
            "cpu" => Some(Self::Cpu),
            _ => None,
        }
    }
}

pub fn order(
    preference: &str,
    native_eligible: bool,
    verified: &[(Backend, u64)],
) -> Result<Vec<Backend>, String> {
    let mut best: [Option<u64>; 5] = [None; 5];
    for &(backend, cost_us) in verified {
        if cost_us == 0 || (backend == Backend::Native && !native_eligible) {
            continue;
        }
        let idx = backend.rank();
        best[idx] = Some(best[idx].map_or(cost_us, |prev| prev.min(cost_us)));
    }

    let pref = preference.trim().to_ascii_lowercase();
    if pref.is_empty() || pref == "auto" {
        let mut ranked: Vec<(Backend, u64)> = Backend::ALL
            .into_iter()
            .filter_map(|b| best[b.rank()].map(|cost| (b, cost)))
            .collect();
        if ranked.is_empty() {
            return Err("無可用的已驗證後端".to_string());
        }
        ranked.sort_by_key(|&(b, cost)| (b == Backend::Cpu, cost, b.rank()));
        return Ok(ranked.into_iter().map(|(b, _)| b).collect());
    }

    let target = Backend::from_name(&pref).ok_or_else(|| format!("無效的後端偏好: {pref}"))?;
    if best[target.rank()].is_some() {
        Ok(vec![target])
    } else {
        Err(format!("指定的後端未通過驗證或不可用: {}", target.name()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_metadata() {
        let cases = [
            (Backend::Native, "native", None),
            (Backend::Nvenc, "nvenc", Some("h264_nvenc")),
            (Backend::Qsv, "qsv", Some("h264_qsv")),
            (Backend::Amf, "amf", Some("h264_amf")),
            (Backend::Cpu, "cpu", Some("libx264")),
        ];
        for (backend, name, codec) in cases {
            assert_eq!(backend.name(), name);
            assert_eq!(backend.codec(), codec);
        }
    }

    #[test]
    fn auto_picks_intel_when_nvidia_unavailable() {
        let verified = [(Backend::Qsv, 4_200), (Backend::Cpu, 9_500)];
        assert_eq!(
            order("auto", false, &verified),
            Ok(vec![Backend::Qsv, Backend::Cpu])
        );
    }

    #[test]
    fn auto_cpu_only_with_blank_preference() {
        let verified = [(Backend::Cpu, 8_000)];
        assert_eq!(order("   ", false, &verified), Ok(vec![Backend::Cpu]));
    }

    #[test]
    fn auto_picks_amd_and_keeps_cpu_last() {
        let verified = [
            (Backend::Cpu, 1_500),
            (Backend::Qsv, 5_000),
            (Backend::Amf, 3_200),
        ];
        assert_eq!(
            order("", false, &verified),
            Ok(vec![Backend::Amf, Backend::Qsv, Backend::Cpu])
        );
    }

    #[test]
    fn auto_dedup_tie_break_and_native_filter() {
        let verified = [
            (Backend::Nvenc, 6_000),
            (Backend::Nvenc, 3_000),
            (Backend::Native, 3_000),
            (Backend::Qsv, 3_000),
            (Backend::Cpu, 10_000),
        ];
        assert_eq!(
            order("AUTO", true, &verified),
            Ok(vec![
                Backend::Native,
                Backend::Nvenc,
                Backend::Qsv,
                Backend::Cpu,
            ])
        );
        assert_eq!(
            order("auto", false, &verified),
            Ok(vec![Backend::Nvenc, Backend::Qsv, Backend::Cpu])
        );
    }

    #[test]
    fn manual_selection_and_invalid_preference() {
        let verified = [(Backend::Amf, 4_000), (Backend::Cpu, 9_000)];
        assert_eq!(order(" AMF ", false, &verified), Ok(vec![Backend::Amf]));
        assert!(order("nvenc", false, &verified).is_err());
        assert!(order("vulkan", true, &verified).is_err());
        assert!(order("native", false, &[(Backend::Native, 1_000)]).is_err());
    }

    #[test]
    fn all_failed_and_invalid_zero_costs() {
        assert!(order("auto", true, &[]).is_err());
        assert!(order("auto", false, &[(Backend::Native, 1_000)]).is_err());
        assert!(order("auto", true, &[(Backend::Nvenc, 0), (Backend::Cpu, 0)]).is_err());
        assert!(order("nvenc", true, &[(Backend::Nvenc, 0)]).is_err());
        assert_eq!(
            order("auto", true, &[(Backend::Nvenc, 0), (Backend::Qsv, 4_500)]),
            Ok(vec![Backend::Qsv])
        );
    }
}

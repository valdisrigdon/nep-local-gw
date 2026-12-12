use nom::{
    bytes::complete::{tag, take},
    number::complete::{be_u16, le_i16, le_u16, le_u32},
    IResult,
};
use serde::Serialize;

/// Inverter model, which selects the physical scaling of the payload fields.
///
/// The AC-power and daily-energy words use different scales per model. The
/// BDM-800 scales were calibrated on 2026-07-05 against a Shelly Outdoor
/// PlugS Gen3 reference meter the inverter feeds through (see CLAUDE.md):
/// the documented BDM-400 scales under-read a live BDM-800 by a flat x1.273
/// (power) / x1.155 (energy) across 20-620 W and three days of history.
#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq, Default)]
pub enum InverterModel {
    #[default]
    Bdm400,
    Bdm800,
    /// BDM-1200-LV and other newer firmware (WiFi fw 3.01.25+): posts a
    /// 69-byte payload to `/t.php` instead of the 45-byte `/i.php`. AC power
    /// scales /25.6 and AC voltage /51.2, validated against the NEP cloud's
    /// own reported power and the app's voltage on a 120 V leg (2026-09-22).
    Bdm1200Lv,
}

impl InverterModel {
    /// Lenient parse of a model name ("BDM-800", "bdm800", ...). Returns
    /// `None` for unrecognized names so callers can warn and pick a default.
    pub fn from_name(name: &str) -> Option<Self> {
        let n: String = name
            .chars()
            .filter(|c| c.is_ascii_alphanumeric())
            .collect::<String>()
            .to_ascii_uppercase();
        match n.as_str() {
            "BDM400" => Some(Self::Bdm400),
            "BDM800" => Some(Self::Bdm800),
            "BDM1200LV" | "BDM1200" => Some(Self::Bdm1200Lv),
            _ => None,
        }
    }

    /// Scales the raw AC-power word (bytes 25-26) to Watts.
    ///
    /// BDM-400: /100 (documented; internally consistent with its captures but
    /// never validated against a reference meter — it may share the BDM-800's
    /// 4/pi error, see CLAUDE.md).
    /// BDM-800: the Shelly-fitted correction is x1.2742 (weighted) / x1.2729
    /// (median), statistically indistinguishable from 4/pi = 1.27324, so the
    /// scale is taken as raw / (25*pi) ~= raw / 78.54.
    fn scale_power_w(self, raw: u16) -> f64 {
        match self {
            Self::Bdm400 => raw as f64 / 100.0,
            Self::Bdm800 => raw as f64 / (25.0 * std::f64::consts::PI),
            // Validated against the NEP cloud's own totalNow (263->302 W) on a
            // live BDM-1200-LV, 2026-09-22.
            Self::Bdm1200Lv => raw as f64 / 25.6,
        }
    }

    /// Scales the raw daily-energy word (bytes 37-38) to Watt-hours.
    ///
    /// BDM-400: 0.2 Wh per count (documented, same caveat as the power scale).
    /// BDM-800: 0.2308 Wh per count — pooled fit over four clean monotonic
    /// counter segments vs the Shelly reference (0.2301..0.2314, ~= 3/13).
    fn scale_energy_wh(self, raw: u16) -> f64 {
        match self {
            Self::Bdm400 => raw as f64 / 5.0,
            Self::Bdm800 => raw as f64 * 0.2308,
            // BDM-1200-LV /t.php daily-energy counter (bytes 37-38, plus the
            // per-input counters at 45/51/57). PROVISIONAL scale: fitted by
            // integrating AC power over a 3-hour, 40-packet capture (5-minute
            // reports, 2026-12-11) -- 632 Wh over 186 counts = 3.40 Wh/count,
            // with each input's counter agreeing (3.39/3.42/3.39). The 5-minute
            // sampling only pins this to a few percent; refine it against the
            // NEP app's daily kWh.
            Self::Bdm1200Lv => raw as f64 * BDM1200LV_WH_PER_COUNT,
        }
    }

    /// Scales the raw AC-voltage word to Volts. The /i.php models use /25.6;
    /// the BDM-1200-LV /t.php voltage word (byte 53) uses /51.2 -- validated
    /// NOTE: on the BDM-1200-LV /t.php this byte-53 word is NOT grid RMS. A
    /// single 122.5 V match was coincidental; it tracks an internal/DC value
    /// that changes with the active PV input (inverse to string voltage), so
    /// treat it as a diagnostic pending further decode.
    fn scale_voltage_v(self, raw: u16) -> f64 {
        match self {
            Self::Bdm1200Lv => raw as f64 / 51.2,
            _ => raw as f64 / 25.6,
        }
    }
}

/// Watt-hours per count of the BDM-1200-LV `/t.php` energy counters.
/// Provisional -- see `InverterModel::scale_energy_wh`.
pub const BDM1200LV_WH_PER_COUNT: f64 = 3.4;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct NepTelemetry {
    /// Model whose scales were used to decode this packet.
    pub model: InverterModel,
    pub serial_number: u32,
    pub status_code: u16,
    pub ac_power_w: f64,
    /// Decoded from bytes 27-28 at /25.6. CAUTION: on the BDM-800 this is an
    /// internal voltage measurement, NOT grid RMS voltage — it rests at
    /// V_peak/2 when idle and droops with output power when generating,
    /// matching grid voltage only around 400-550 W (see CLAUDE.md). The
    /// BDM-400's "grid voltage" interpretation is unconfirmed against a
    /// reference meter and likely has the same behaviour.
    pub ac_voltage_v: f64,
    pub operating_flags: u16,
    /// Total DC input current in Amperes (sum of both MPPT channels).
    pub dc_current_a: f64,
    /// DC input current, MPPT channel 1 (byte 31). Always 0 on single-input BDM-400.
    pub dc_current_ch1_a: f64,
    /// DC input current, MPPT channel 2 (byte 32). The single string on BDM-400.
    pub dc_current_ch2_a: f64,
    pub ac_freq_hz: f64,
    pub dc_voltage_v: f64,
    pub temp_c: f64,
    pub daily_energy_wh: f64,
    pub version: String,
    pub version_raw: u16,
    pub reactive_power_var: f64,
    /// Per-PV-input AC power in Watts (index 0 = input/addr 1 .. 2 = input/addr 3).
    /// Only populated for the BDM-1200-LV `/t.php` payload (offsets 43/49/55,
    /// 6-byte stride, each u16 LE /25.6); they sum to `ac_power_w`. Zeroed on
    /// the /i.php models. Validated 59/59 payloads on a live 3-input unit.
    pub pv_input_power_w: [f64; 3],
    /// Per-PV-input daily energy in Watt-hours (index 0 = input 1).
    /// Only populated for the BDM-1200-LV `/t.php` payload: the u16 LE word
    /// right after each input's power word (offsets 45/51/57). The three sum
    /// to the total counter at 37 to within ~2 counts (rounding). Zeroed on
    /// the /i.php models.
    pub pv_input_energy_wh: [f64; 3],
}

impl NepTelemetry {
    /// Decodes the w0 status code into a human-readable error state string.
    pub fn error_state_str(&self) -> &'static str {
        match self.status_code {
            0x0000 => "OK",
            0x0020 => "Grid Loss / Islanding",
            0x0004 => "Anti-Islanding Reconnection Sync Timer",
            _ => "Unknown Error",
        }
    }

    /// Decodes the w8 low byte into a human-readable operating mode string.
    ///
    /// The mode byte is model-specific: a live BDM-800 emits 0x05 while
    /// generating at full power (confirmed against a reference meter all day
    /// on 2026-07-05), whereas on the BDM-400 0x05 was only ever seen during
    /// a grid-event transition. The documented bit-mask reading (bit0 sleep /
    /// bit1 MPPT / bit2 relay) does not transfer across models.
    pub fn operating_mode_str(&self) -> &'static str {
        let w8_low = self.version_raw & 0xFF;
        match (self.model, w8_low) {
            (InverterModel::Bdm800, 0x05) => "Generating",
            (_, 0x01) => "Deep Sleep",
            (_, 0x04) => "Awake Standby",
            (_, 0x05) => "Active Standby",
            (_, 0x06) => "Generating",
            _ => "Unknown State",
        }
    }
}

/// Validates the dual checksums at the end of a 45-byte payload.
/// Checksum is calculated on bytes 1 to 42 (inclusive).
pub fn validate_checksums(data: &[u8]) -> bool {
    if data.len() < 45 {
        return false;
    }
    let body = &data[1..43];
    let sum: u8 = body.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    let xor: u8 = body.iter().fold(0u8, |acc, &b| acc ^ b);
    data[43] == sum && data[44] == xor
}

fn parse_header(input: &[u8]) -> IResult<&[u8], ()> {
    // 0: Signature 'y' (0x79)
    let (input, _) = tag([0x79])(input)?;
    // 1-2: Length (0x0026 = 38 bytes)
    let (input, _) = tag([0x26, 0x00])(input)?;
    // 3-4: Cmd type (0x4014)
    let (input, _) = tag([0x40, 0x14])(input)?;
    // 5-12: Gateway / AP identifier (8 bytes). This is NOT a fixed constant.
    // The BDM-400 emits 0xFF padding here, but the BDM-800 emits a different
    // value (observed: `00 00 0f 0f 0f 0f 00 00`). The original
    // `tag([0xFF; 8])` therefore hard-rejected every non-BDM-400 device with
    // "Header parsing failed", even though the packet and its checksums were
    // valid. Skip the field instead of matching it. See CLAUDE.md.
    let (input, _) = take(8usize)(input)?;
    // 13-14: Data Length (0x001c = 28 bytes)
    let (input, _) = tag([0x1C, 0x00])(input)?;
    Ok((input, ()))
}

fn parse_data_section(input: &[u8], model: InverterModel) -> IResult<&[u8], NepTelemetry> {
    // 15-18: Sync marker. Usually 0xC3C3C3C3, but after an inverter reset a
    // live BDM-800 was observed emitting 0xFFFFFFFF here — presumably an
    // "uninitialized" placeholder, just like the 0xFF Gateway/AP field on the
    // BDM-400. The old exact match rejected such packets even though their
    // checksums were valid. Packet integrity is already guaranteed by the dual
    // checksums validated in parse_payload(), so skip the field instead of
    // matching it. See CLAUDE.md.
    let (input, _) = take(4usize)(input)?;
    // 19-22: Serial number
    let (input, serial_number) = le_u32(input)?;
    // 23-24: Status code
    let (input, status_code) = le_u16(input)?;
    // 25-26: AC Power
    let (input, ac_power_raw) = le_u16(input)?;
    // 27-28: voltage word — an internal measurement, not grid RMS (see the
    // ac_voltage_v field docs and CLAUDE.md).
    let (input, ac_voltage_raw) = le_u16(input)?;
    // 29-30: Operating flags
    let (input, operating_flags) = le_u16(input)?;
    // 31-32: DC Current (BE)
    let (input, dc_current_raw) = be_u16(input)?;
    // 33-34: AC Grid Frequency
    let (input, ac_freq_raw) = le_u16(input)?;
    // 35-36: Temperature
    let (input, temp_raw) = le_u16(input)?;
    // 37-38: Daily Energy
    let (input, daily_energy_raw) = le_u16(input)?;
    // 39-40: Version
    let (input, version_raw) = le_u16(input)?;
    // 41-42: Reactive Power (signed)
    let (input, reactive_power_raw) = le_i16(input)?;

    let ac_power_w = model.scale_power_w(ac_power_raw);
    let ac_voltage_v = ac_voltage_raw as f64 / 25.6;
    // DC input current. On the single-input BDM-400 the high byte (offset 31)
    // is always 0x00 and the low byte (offset 32) carries the single string's
    // current at /10 A, so the historical `be_u16 / 10` worked. The dual-MPPT
    // BDM-800 populates BOTH bytes (one per string), which made `be_u16 / 10`
    // explode to a nonsensical ~977 A.
    //
    // We instead decode the two bytes as independent per-string currents at
    // /10 A. This is exact for the BDM-400 (ch1 == 0, so the total equals the
    // old value and the existing unit tests still pass) and physically sane
    // for the BDM-800 (e.g. 3.8 A + 4.2 A = 8.0 A total).
    //
    // NOTE: the byte->channel mapping (31 = ch1, 32 = ch2) is a HYPOTHESIS
    // derived from a single BDM-800 packet — see CLAUDE.md. Treat `dc_current_a`
    // (the total) as the robust figure and confirm ch1/ch2 individually against
    // a capture series before relying on them.
    let dc_current_ch1_a = (dc_current_raw >> 8) as f64 / 10.0;
    let dc_current_ch2_a = (dc_current_raw & 0xFF) as f64 / 10.0;
    let dc_current_a = dc_current_ch1_a + dc_current_ch2_a;
    let ac_freq_hz = ac_freq_raw as f64 / 256.0;
    let temp_c = temp_raw as f64 / 100.0;
    let daily_energy_wh = model.scale_energy_wh(daily_energy_raw);
    let dc_voltage_v = if dc_current_a > 0.05 {
        (ac_power_w / (0.96 * dc_current_a)).min(60.0)
    } else {
        0.0
    };
    let reactive_power_var = reactive_power_raw as f64 / 100.0;
    let version = format!("{}.{:02}", version_raw / 100, version_raw % 100);

    Ok((
        input,
        NepTelemetry {
            model,
            serial_number,
            status_code,
            ac_power_w,
            ac_voltage_v,
            operating_flags,
            dc_current_a,
            dc_current_ch1_a,
            dc_current_ch2_a,
            ac_freq_hz,
            dc_voltage_v,
            temp_c,
            daily_energy_wh,
            version,
            version_raw,
            reactive_power_var,
            pv_input_power_w: [0.0, 0.0, 0.0],
            pv_input_energy_wh: [0.0, 0.0, 0.0],
        },
    ))
}

/// Parses the entire 45-byte payload, scaling fields for the given model.
pub fn parse_payload(input: &[u8], model: InverterModel) -> Result<NepTelemetry, String> {
    if input.len() < 45 {
        return Err(format!(
            "Payload too short: expected 45 bytes, got {}",
            input.len()
        ));
    }
    if !validate_checksums(input) {
        return Err("Checksum validation failed".to_string());
    }

    let (remaining, _) =
        parse_header(input).map_err(|e| format!("Header parsing failed: {:?}", e))?;
    let (_, telemetry) = parse_data_section(remaining, model)
        .map_err(|e| format!("Data section parsing failed: {:?}", e))?;
    Ok(telemetry)
}

/// Parse the 69-byte `/t.php` payload emitted by newer NEP firmware (e.g. the
/// BDM-1200-LV on WiFi fw 3.01.25+). Same `0x79`/`0x4014` framing and dual
/// checksums as the 45-byte `/i.php` payload, but with an extended 52-byte data
/// section. The per-input DC currents have not been located yet and are
/// reported as 0.
///
/// Field map (offsets into the 69-byte frame), validated 2026-09 / 2026-12:
/// * `19..23` u32 LE  serial number
/// * `23..25` u16 LE  status code
/// * `25..27` u16 LE  AC power   (`scale_power_w`  -> /25.6 W on BDM-1200-LV)
/// * `33..35` u16 LE  frequency  (/256 Hz)
/// * `35..37` u16 LE  DSP temperature (/100 C)
/// * `37..39` u16 LE  daily energy, total (`scale_energy_wh`, provisional 3.4 Wh/count)
/// * `43/49/55` u16 LE  PV input 1/2/3 AC power (/25.6 W; sum to the total)
/// * `45/51/57` u16 LE  PV input 1/2/3 daily energy (same scale; sum to 37..39)
/// * `53..55` u16 LE  internal voltage (/51.2) -- NOT grid RMS; input-dependent
///
/// Bytes 37-38 were long taken for an upload counter, but a 40-packet capture
/// (2026-12-11) showed it rising in proportion to power x time (2-3 counts per
/// 5-minute report at ~100 W, 5-8 at ~300 W) and equal to the sum of the three
/// per-input counters -- i.e. a daily energy accumulator. In single-input
/// captures byte 57 "duplicating" byte 37 is the same fact: only input 3 was
/// producing.
pub fn parse_tphp_payload(input: &[u8], model: InverterModel) -> Result<NepTelemetry, String> {
    if input.len() < 69 {
        return Err(format!(
            "Payload too short: expected 69 bytes, got {}",
            input.len()
        ));
    }
    let data = &input[..69];
    if data[0] != 0x79 {
        return Err(format!("Bad start byte: 0x{:02x}", data[0]));
    }
    // Dual checksums over bytes 1..67 (additive sum + XOR), stored at 67/68 --
    // the same scheme as /i.php, just at the extended frame's offsets.
    let body = &data[1..67];
    let sum: u8 = body.iter().fold(0u8, |acc, &b| acc.wrapping_add(b));
    let xor: u8 = body.iter().fold(0u8, |acc, &b| acc ^ b);
    if data[67] != sum || data[68] != xor {
        return Err("Checksum validation failed".to_string());
    }

    let u16le = |o: usize| (data[o] as u16) | ((data[o + 1] as u16) << 8);
    let round2 = |v: f64| (v * 100.0).round() / 100.0;
    let serial_number = (data[19] as u32)
        | ((data[20] as u32) << 8)
        | ((data[21] as u32) << 16)
        | ((data[22] as u32) << 24);

    Ok(NepTelemetry {
        model,
        serial_number,
        status_code: u16le(23),
        ac_power_w: round2(model.scale_power_w(u16le(25))),
        ac_voltage_v: round2(model.scale_voltage_v(u16le(53))),
        operating_flags: u16le(29),
        dc_current_a: 0.0,
        dc_current_ch1_a: 0.0,
        dc_current_ch2_a: 0.0,
        ac_freq_hz: round2(u16le(33) as f64 / 256.0),
        dc_voltage_v: 0.0,
        temp_c: round2(u16le(35) as f64 / 100.0),
        daily_energy_wh: round2(model.scale_energy_wh(u16le(37))),
        version: String::new(),
        version_raw: u16le(39),
        reactive_power_var: 0.0,
        pv_input_power_w: [
            round2(model.scale_power_w(u16le(43))),
            round2(model.scale_power_w(u16le(49))),
            round2(model.scale_power_w(u16le(55))),
        ],
        pv_input_energy_wh: [
            round2(model.scale_energy_wh(u16le(45))),
            round2(model.scale_energy_wh(u16le(51))),
            round2(model.scale_energy_wh(u16le(57))),
        ],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_tphp_bdm1200lv() {
        // Live BDM-1200-LV /t.php packet, serial 0x86513AE0.
        let hex = "793e004014ffffffffffffffff3400c3c3c3c3e03a51860000431a3f00700800010e3c600e120005eb3f00000000007f00000000002018431a120000000000000061d5256b";
        let bytes = hex::decode(hex).unwrap();
        let t = parse_tphp_payload(&bytes, InverterModel::Bdm1200Lv).unwrap();
        assert_eq!(t.serial_number, 0x86513ae0);
        assert_eq!(t.ac_power_w, 262.62); // 6723 / 25.6
        assert_eq!(t.ac_voltage_v, 120.63); // 6176 / 51.2 (round half away from zero)
        assert_eq!(t.ac_freq_hz, 60.05); // 15374 / 256
        assert_eq!(t.temp_c, 36.8); // 3680 / 100
        // Single input active (PV3/addr3 @55); inputs 1 and 2 idle. The three
        // per-input powers sum to the total AC power.
        assert_eq!(t.pv_input_power_w, [0.0, 0.0, 262.62]);
        let sum: f64 = t.pv_input_power_w.iter().sum();
        assert!((sum - t.ac_power_w).abs() < 0.05, "per-input sum {sum} vs total {}", t.ac_power_w);
        // Energy: total counter 18 (byte 37); only input 3 producing, so its
        // counter (byte 57) carries all of it.
        assert_eq!(t.daily_energy_wh, 61.2); // 18 * 3.4
        assert_eq!(t.pv_input_energy_wh, [0.0, 0.0, 61.2]);
    }

    #[test]
    fn test_parse_tphp_three_inputs_with_energy() {
        // Live 3-input BDM-1200-LV /t.php packet (2026-12-11 12:17, ~499 W),
        // serial anonymized to 0xDEADBEEF with both checksums recomputed.
        // Bytes 15-18 are 0x2813c1f0 rather than 0xC3C3C3C3 on this unit.
        let hex = "793e004014ffffffffffffffff34002813c1f0efbeadde0000ee316b1b80080001253c310ccd0005ec6b1b6e1043003e1bd3104500fe1aab104400000000000000badbe0c4";
        let bytes = hex::decode(hex).unwrap();
        let t = parse_tphp_payload(&bytes, InverterModel::Bdm1200Lv).unwrap();
        assert_eq!(t.serial_number, 0xdeadbeef);
        assert_eq!(t.ac_power_w, 499.3); // 12782 / 25.6
        assert_eq!(t.pv_input_power_w, [164.3, 168.24, 166.68]); // 4206, 4307, 4267
        let p_sum: f64 = t.pv_input_power_w.iter().sum();
        assert!((p_sum - t.ac_power_w).abs() < 0.1);
        // Energy counters: total 205, inputs 67 + 69 + 68 = 204 (within rounding).
        assert_eq!(t.daily_energy_wh, 697.0); // 205 * 3.4
        assert_eq!(t.pv_input_energy_wh, [227.8, 234.6, 231.2]);
        let e_sum: f64 = t.pv_input_energy_wh.iter().sum();
        assert!((e_sum - t.daily_energy_wh).abs() <= 2.0 * BDM1200LV_WH_PER_COUNT);
    }

    /// All 40 packets of a 3-hour live capture from a 3-input BDM-1200-LV
    /// (2026-12-11 09:04-12:17, one report every ~297 s, ~70-500 W), in
    /// order. Serial anonymized to 0xDEADBEEF with both checksums recomputed;
    /// every other byte is as captured.
    const BDM1200LV_CAPTURE_2026_12_11: [&str; 40] = [
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000ee09891b200800011a3cff0a130005ec891b3c0306009a1b61030600581b500306000000000000009c89024e",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000f6093b1c20080001033c010b160005ec3b1c4f030700171c7b030700341c2c0307000000000000005b8c8882",
        "793e004014ffffffffffffffff34002813c1f0efbeadde000068075f1a100800012c3c310b180005ec5f1a76020700801a7c020800381a740208000000000000003f8037a7",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000d90fa21b20080001263c300b1a0005eca21b2e050800b21b4f050800421b5b050800000000000000f095c3f9",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000cb0b621c20080001263c310b1d0005ec621c8a0309007b1a7e040a00f91bc3030a00000000000000de8e90a2",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000240df01b20080001373c600b200005ecf01bd7030a00911aac040a004f1aa0040a000000000000005b8f8b07",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00007a0fff1a30080001313c6f0b230005ecff1a0f050b001f1b3c050c00c71a2d050b000000000000004a93728e",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00006913581b400800012e3c600b270005ec581b67060c00941b79060d00011b88060d00000000000000909c11f7",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000ca10351b400800011a3c600b2c0005ec351b81050e004a1ba9050e00021b9e050e00000000000000b79653b9",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00002a08d91c30080001143c610b2f0005ecd91c69020f00351c3b0310008c1c86020f00000000000000288b1e34",
        "793e004014ffffffffffffffff34002813c1f0efbeadde000009092e1c300800012f3c910b310005ec2e1c0b031000331c280310002a1cd4021000000000000000798bc210",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000380da01a300800011a3cc00b330005eca01a92041000b01ab2041100f11bf30311000000000000001e8f105c",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000940f1e1b400800011d3cc00b370005ec1e1b15051200051b4b051200de1a330512000000000000002f943f8b",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000820d5f1c300800011a3caf0b3b0005ec5f1cd0031300a61add041400901ad4041300000000000000c491613d",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00002509061b300800011a3c9f0b3d0005ec061bf9021400321b08031400831a23031400000000000000cb865c3c",
        "793e004014ffffffffffffffff34002813c1f0efbeadde000093090e1b20080001173c800b3f0005ec0e1b260314002a1b42031500e41a2a031500000000000000e2878c40",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000ce0e8d1a30080001143c710b420005ec8d1ad8041500b01a020516006b1af40416000000000000006890a76b",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00008c0dff1a30080001083c7f0b450005ecff1a64041600bc1a8d041700201a990417000000000000008f8ef1dd",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000760b151c20080001203c900b480005ec151c8e0317001d1b47041800d61ba0031800000000000000c68e61fd",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000150cca1a20080001173ca00b4a0005ecca1a65041800f01a6f041900581c40031800000000000000ce8d6ed8",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000140fda1a30080001143ca00b4d0005ecda1ae7041900a91a1d051a00321a0f0519000000000000009291fe00",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000d60f2e1a20080001053c9f0b510005ec2e1a44051a00141b52051b00db1a3f051b00000000000000ba925143",
        "793e004014ffffffffffffffff34002813c1f0efbeadde000067156a1b30080001033c8f0b550005ec6a1bfc061c00961b3f071d005c1b2b071c000000000000005ea1b6fc",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000ba1faa1b400800012e3c800b5b0005ecaa1b750a1e00bf1bb00a1f006a1b940a1e00000000000000f3b60965",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00002a1a231b400800012c3c900b620005ec231b9a082000321be50821001a1ba908200000000000000002aa1070",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00006f138c1b400800011d3c900b670005ec8c1b4a0622005e1ba3062300181b82062200000000000000869dfe64",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000ab10b21a30080001293c900b6b0005ecb21a89052300401b97052400d81a8a052300000000000000ee95bdaf",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00009b11501b300800011a3c800b6f0005ec501bca0524007b1be50525000b1bea0525000000000000006099a983",
        "793e004014ffffffffffffffff34002813c1f0efbeadde000041149f1b20080001143c7f0b740005ec9f1ba1062600951bda0627004d1bc50626000000000000009a9f2989",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00002c17791b30080001173c7f0b790005ec791b94072700991bc1072900fd1ad7072800000000000000f6a4eb2f",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000401a321b40080001203c710b7f0005ec321b9d082900281bf1082b00051bb1082a000000000000003daa86d2",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000b31b511b40080001233c800b850005ec511b1a092b007d1b4c092d00f81a4c092c00000000000000c7ada0b8",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00001520891b500800012f3c900b8c0005ec891b920a2e00a01be50a2f006a1b9d0a2e00000000000000cab7b98f",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000cd236b1b500800011a3ca00b940005ec6b1bc20b30008d1b140c3200411bf50b3100000000000000ccbecb93",
        "793e004014ffffffffffffffff34002813c1f0efbeadde000041246f1b50080001263cb10b9c0005ec6f1bea0b33006b1b410c3500431b150c3400000000000000cbbfcc44",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000f523471b60080001203cc10ba50005ec471be00b3600791b180c3700181bfb0b3700000000000000f0be1345",
        "793e004014ffffffffffffffff34002813c1f0efbeadde000038227a1b60080001203cd10bad0005ec7a1b390b38006e1b910b3a00281b6d0b390000000000000001bc3189",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000621b601b50080001233cf00bb40005ec601bed083b005c1b43093d00f71a31093c0000000000000000ae1246",
        "793e004014ffffffffffffffff34002813c1f0efbeadde00005c215e1b60080001293cf00bbc0005ec5e1b000b3d00781b310b3f00201b290b3e0000000000000058badc4c",
        "793e004014ffffffffffffffff34002813c1f0efbeadde0000ee316b1b80080001253c310ccd0005ec6b1b6e1043003e1bd3104500fe1aab104400000000000000badbe0c4",
    ];

    #[test]
    fn test_parse_tphp_capture_series_invariants() {
        let mut prev_total: Option<f64> = None;
        let mut prev_inputs: Option<[f64; 3]> = None;
        for (i, hex) in BDM1200LV_CAPTURE_2026_12_11.iter().enumerate() {
            let bytes = hex::decode(hex).unwrap();
            let t = parse_tphp_payload(&bytes, InverterModel::Bdm1200Lv)
                .unwrap_or_else(|e| panic!("packet {i} failed to parse: {e}"));
            assert_eq!(t.serial_number, 0xdeadbeef, "packet {i}");
            assert_eq!(t.status_code, 0, "packet {i}");

            // The three per-input powers sum to the total (rounding only).
            let p_sum: f64 = t.pv_input_power_w.iter().sum();
            assert!(
                (p_sum - t.ac_power_w).abs() < 0.1,
                "packet {i}: inputs {:?} sum {p_sum} vs total {}",
                t.pv_input_power_w,
                t.ac_power_w
            );

            // Plausible ranges for a sunny-morning 60 Hz US capture.
            assert!(t.ac_power_w > 50.0 && t.ac_power_w < 1200.0, "packet {i}: {} W", t.ac_power_w);
            assert!((59.9..60.3).contains(&t.ac_freq_hz), "packet {i}: {} Hz", t.ac_freq_hz);
            assert!((20.0..40.0).contains(&t.temp_c), "packet {i}: {} C", t.temp_c);

            // The per-input energy counters sum to the total counter to within
            // 2 counts (per-input rounding).
            let e_sum: f64 = t.pv_input_energy_wh.iter().sum();
            assert!(
                (e_sum - t.daily_energy_wh).abs() <= 2.0 * BDM1200LV_WH_PER_COUNT + 1e-9,
                "packet {i}: inputs {:?} sum {e_sum} vs total {}",
                t.pv_input_energy_wh,
                t.daily_energy_wh
            );

            // Daily energy only ever rises within a day: total and per input.
            if let Some(prev) = prev_total {
                assert!(t.daily_energy_wh >= prev, "packet {i}: total fell {prev} -> {}", t.daily_energy_wh);
            }
            if let Some(prev) = prev_inputs {
                for k in 0..3 {
                    assert!(
                        t.pv_input_energy_wh[k] >= prev[k],
                        "packet {i}: input {} fell {} -> {}",
                        k + 1,
                        prev[k],
                        t.pv_input_energy_wh[k]
                    );
                }
            }
            prev_total = Some(t.daily_energy_wh);
            prev_inputs = Some(t.pv_input_energy_wh);
        }
        // Whole-capture rise: counter 19 -> 205.
        assert_eq!(prev_total, Some(697.0));
    }

    #[test]
    fn test_parse_tphp_second_sample() {
        let hex = "793e004014ffffffffffffffff3400c3c3c3c3e03a51860000f41c4f0060080001fc3b510f370005eb4f0000000000800000000000dc17f41c3700000000000000b9dbde64";
        let bytes = hex::decode(hex).unwrap();
        let t = parse_tphp_payload(&bytes, InverterModel::Bdm1200Lv).unwrap();
        assert_eq!(t.serial_number, 0x86513ae0);
        assert_eq!(t.ac_power_w, 289.53); // 7412 / 25.6
        assert_eq!(t.ac_voltage_v, 119.3); // 6108 / 51.2
        assert_eq!(t.ac_freq_hz, 59.98); // 15356 / 256
        assert_eq!(t.temp_c, 39.21); // 3921 / 100
    }

    #[test]
    fn test_parse_tphp_rejects_bad_checksum() {
        let mut bytes = hex::decode("793e004014ffffffffffffffff3400c3c3c3c3e03a51860000431a3f00700800010e3c600e120005eb3f00000000007f00000000002018431a120000000000000061d5256b").unwrap();
        let n = bytes.len();
        bytes[n - 1] ^= 0xff; // corrupt XOR checksum
        assert!(parse_tphp_payload(&bytes, InverterModel::Bdm1200Lv).is_err());
    }

    #[test]
    fn test_parse_tphp_rejects_short() {
        assert!(parse_tphp_payload(&[0x79; 45], InverterModel::Bdm1200Lv).is_err());
    }

    #[test]
    fn test_inverter_model_from_name_bdm1200lv() {
        assert_eq!(InverterModel::from_name("BDM-1200-LV"), Some(InverterModel::Bdm1200Lv));
        assert_eq!(InverterModel::from_name("bdm1200"), Some(InverterModel::Bdm1200Lv));
    }

    #[test]
    fn test_parse_payload1() {
        let hex = "7926004014ffffffffffffffff1c00c3c3c3c3785634120000755752172010002bfe31cf145c1a0684bb2e395f";
        let bytes = hex::decode(hex).unwrap();
        assert!(validate_checksums(&bytes));
        let telemetry = parse_payload(&bytes, InverterModel::Bdm400).unwrap();
        assert_eq!(telemetry.serial_number, 0x12345678);
        assert_eq!(telemetry.ac_power_w, 223.89);
        assert_eq!(telemetry.ac_voltage_v, 233.203125); // 5970 / 25.6
        assert_eq!(telemetry.ac_freq_hz, 49.9921875); // 12798 / 256
        assert_eq!(telemetry.temp_c, 53.27);
        assert_eq!(telemetry.daily_energy_wh, 1349.6);
    }

    #[test]
    fn test_parse_payload6() {
        let hex = "7926004014ffffffffffffffff1c00c3c3c3c3785634120000443552183010001af8312f136a21068402026f5b";
        let bytes = hex::decode(hex).unwrap();
        assert!(validate_checksums(&bytes));
        let telemetry = parse_payload(&bytes, InverterModel::Bdm400).unwrap();
        assert_eq!(telemetry.serial_number, 0x12345678);
        assert_eq!(telemetry.ac_power_w, 136.36);
        assert_eq!(telemetry.dc_current_a, 2.6);
        assert_eq!(telemetry.reactive_power_var, 5.14);
        assert_eq!(telemetry.temp_c, 49.11);
        assert_eq!(telemetry.daily_energy_wh, 1710.8);
    }

    #[test]
    fn test_parse_payload_bdm800() {
        // NEP BDM-800 packet captured from a live unit. The serial number has
        // been anonymized to 0xDEADBEEF (bytes 19..22) with both checksums
        // recomputed; every other byte is as captured.
        // Distinguishing features vs the BDM-400 fixtures above:
        //   - Gateway/AP field (bytes 5..12) is `00 00 0f 0f 0f 0f 00 00`, NOT
        //     0xFF padding. The old strict `tag([0xFF; 8])` rejected this packet.
        //   - Both DC-current bytes (31, 32) are populated (dual-MPPT), so the
        //     old `be_u16 / 10` produced ~977 A. Per-channel decode fixes it.
        let hex = "792600401400000f0f0f0f00001c00c3c3c3c3efbeadde0000bd56cb172010262ab0317013ab12058c05e02270";
        let bytes = hex::decode(hex).unwrap();
        assert!(validate_checksums(&bytes));
        let t = parse_payload(&bytes, InverterModel::Bdm800).unwrap();

        // AC power and daily energy use the Shelly-calibrated BDM-800 scales
        // (raw * 4/(100*pi) W and raw * 0.2308 Wh); the other fields decode
        // identically to the BDM-400 layout.
        assert_eq!(t.serial_number, 0xdeadbeef);
        assert!((t.ac_power_w - 282.72).abs() < 0.01); // 22205 * 4/(100*pi)
        assert_eq!(t.ac_freq_hz, 49.6875); // 12720 / 256
        assert!((t.ac_voltage_v - 237.93).abs() < 0.01); // 6091 / 25.6
        assert!((t.daily_energy_wh - 1102.99).abs() < 0.01); // 4779 * 0.2308
        // Mode byte 0x05 means "generating" on the BDM-800 (confirmed against
        // a reference meter), not the BDM-400's "Active Standby".
        assert_eq!(t.operating_mode_str(), "Generating");

        // DC-side: two per-string currents that sum to a physically sane total,
        // instead of the ~977 A the single-BE-u16 interpretation produced.
        assert_eq!(t.dc_current_ch1_a, 3.8); // byte 31 = 0x26 = 38 -> /10
        assert_eq!(t.dc_current_ch2_a, 4.2); // byte 32 = 0x2a = 42 -> /10
        assert_eq!(t.dc_current_a, 8.0);
    }

    #[test]
    fn test_parse_payload_bdm800_post_reset_sync_marker() {
        // Captured from the same live BDM-800 on the first report after the
        // inverter was reset (serial anonymized to 0xDEADBEEF, checksums
        // recomputed; every other byte as captured). Bytes 15..19 — normally
        // the 0xC3C3C3C3 sync marker — read 0xFFFFFFFF here, which the old
        // exact match rejected despite both checksums validating.
        let hex = "792600401400000f0f0f0f00001c00ffffffffefbeadde0000b8ae581650104a55a631cf149104058c94cd1a42";
        let bytes = hex::decode(hex).unwrap();
        assert!(validate_checksums(&bytes));
        let t = parse_payload(&bytes, InverterModel::Bdm800).unwrap();

        assert_eq!(t.serial_number, 0xdeadbeef);
        assert!((t.ac_power_w - 569.49).abs() < 0.01); // 44728 * 4/(100*pi)
        assert!((t.ac_voltage_v - 223.44).abs() < 0.01); // 5720 / 25.6
        assert_eq!(t.ac_freq_hz, 49.6484375); // 12710 / 256
        assert_eq!(t.temp_c, 53.27);
        assert!((t.daily_energy_wh - 269.81).abs() < 0.01); // 1169 * 0.2308; low: reset cleared the accumulator
        assert_eq!(t.dc_current_ch1_a, 7.4); // byte 31 = 0x4a = 74 -> /10
        assert_eq!(t.dc_current_ch2_a, 8.5); // byte 32 = 0x55 = 85 -> /10
        assert_eq!(t.reactive_power_var, -129.08);
    }

    #[test]
    fn test_parse_payload_rejects_bad_checksums() {
        // Corrupting any body byte must fail checksum validation, now the only
        // integrity guard for the relaxed gateway/AP and sync-marker fields.
        let hex = "792600401400000f0f0f0f00001c00ffffffffefbeadde0000b8ae581650104a55a631cf149104058c94cd1a42";
        let mut bytes = hex::decode(hex).unwrap();
        bytes[25] ^= 0x01;
        assert!(!validate_checksums(&bytes));
        assert_eq!(
            parse_payload(&bytes, InverterModel::Bdm800).unwrap_err(),
            "Checksum validation failed"
        );
    }

    #[test]
    fn test_inverter_model_from_name() {
        assert_eq!(InverterModel::from_name("BDM-800"), Some(InverterModel::Bdm800));
        assert_eq!(InverterModel::from_name("bdm800"), Some(InverterModel::Bdm800));
        assert_eq!(InverterModel::from_name("BDM 400"), Some(InverterModel::Bdm400));
        assert_eq!(InverterModel::from_name("BDM-600"), None);
    }
}

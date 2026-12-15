//! Adapt already-resolved pack records to the chip driver's input.

use psiv_data::{SoundFiles, SoundRecord, SoundTrackKind, SoundTrackRecord};

use crate::{
    DacSample, FmVoice, ModulationEnvelope, PsgEnvelope, SequenceError, SoundBank, SoundSequence,
    SoundTrack, TrackKind,
};

impl TryFrom<&SoundFiles> for SoundBank {
    type Error = SequenceError;

    /// Preserve the data layer's music and effect ordering, followed by
    /// the sample table. A pack without sound produces an empty bank.
    fn try_from(files: &SoundFiles) -> Result<Self, Self::Error> {
        let envelopes = files
            .volume_envelopes()
            .iter()
            .cloned()
            .map(PsgEnvelope::from_bytes)
            .collect::<Vec<_>>();
        let modulation_envelopes = files
            .modulation_envelopes()
            .iter()
            .cloned()
            .map(ModulationEnvelope::from_bytes)
            .collect::<Vec<_>>();
        let sequences = files
            .music_records()
            .chain(files.sfx_records())
            .map(|record| sequence(record, &envelopes, &modulation_envelopes))
            .collect::<Result<_, _>>()?;
        let dac_samples = files
            .dac_samples()
            .map(|(id, bytes)| DacSample {
                id,
                bytes: bytes.to_vec(),
            })
            .collect();
        Ok(Self::new(sequences, dac_samples))
    }
}

fn sequence(
    record: &SoundRecord,
    envelopes: &[PsgEnvelope],
    modulation_envelopes: &[ModulationEnvelope],
) -> Result<SoundSequence, SequenceError> {
    let voices = record
        .voices
        .iter()
        .map(|bytes| FmVoice::from_bytes(bytes))
        .collect::<Result<_, _>>()?;
    let tracks = record.tracks.iter().map(track).collect();
    Ok(
        SoundSequence::new(record.id, record.tempo, voices, envelopes.to_vec(), tracks)
            .with_modulation_envelopes(modulation_envelopes.to_vec()),
    )
}

fn track(source: &SoundTrackRecord) -> SoundTrack {
    let kind = match source.kind {
        SoundTrackKind::Fm => TrackKind::Fm,
        SoundTrackKind::Psg => TrackKind::Psg,
    };
    let mut track = SoundTrack::with_channel(kind, Some(source.channel), source.bytes.clone())
        .start_offset(source.start_offset)
        .volume(source.initial_volume);
    track.initial_voice = source.initial_voice;
    track.initial_transpose = source.initial_transpose;
    track.psg_envelope = source.psg_envelope;
    track.modulation_envelope = source.modulation_envelope;
    track.tick_multiplier = source.tick_multiplier;
    track.dac = source.dac;
    track
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_without_sound_resolves_to_an_empty_bank() {
        assert_eq!(
            SoundBank::try_from(&SoundFiles::default()),
            Ok(SoundBank::default())
        );
    }

    fn record() -> SoundRecord {
        let fm = SoundTrackRecord {
            kind: SoundTrackKind::Fm,
            channel: 5,
            bytes: vec![0x11, 0x22, 0x33, 0x44],
            start_offset: 2,
            initial_voice: Some(0),
            initial_transpose: -7,
            initial_volume: -5,
            psg_envelope: None,
            modulation_envelope: None,
            tick_multiplier: 3,
            dac: true,
        };
        let psg = SoundTrackRecord {
            kind: SoundTrackKind::Psg,
            channel: 3,
            bytes: vec![0x55, 0x66],
            start_offset: 1,
            initial_voice: None,
            initial_transpose: 8,
            initial_volume: 9,
            psg_envelope: Some(1),
            modulation_envelope: Some(0),
            tick_multiplier: 2,
            dac: false,
        };
        SoundRecord {
            id: 0x81,
            symbol: String::from("fixture"),
            tempo: 41,
            voices: vec![(0..25).collect()],
            tracks: vec![fm, psg],
        }
    }

    #[test]
    fn preserves_record_prefix_offsets_signed_fields_and_envelope_indices() {
        let record = record();
        let envelopes = [
            PsgEnvelope::from_bytes([1, 2]),
            PsgEnvelope::from_bytes([3]),
        ];
        let modulation = [ModulationEnvelope::from_bytes([4, 5])];
        let seq = sequence(&record, &envelopes, &modulation).unwrap();
        assert_eq!((seq.id, seq.tempo), (0x81, 41));
        assert_eq!(
            seq.fm_voices,
            [FmVoice::from_bytes(&record.voices[0]).unwrap()]
        );
        assert_eq!(seq.psg_envelopes, envelopes);
        assert_eq!(seq.modulation_envelopes, modulation);
        assert_eq!(seq.tracks.len(), 2);
        for (src, dst) in record.tracks.iter().zip(&seq.tracks) {
            assert_eq!(dst.channel, Some(src.channel));
            assert_eq!(dst.bytes, src.bytes);
            assert_eq!(dst.start_offset, src.start_offset);
            assert_eq!(dst.initial_voice, src.initial_voice);
            assert_eq!(dst.initial_pan, 0xc0);
            assert_eq!(dst.initial_transpose, src.initial_transpose);
            assert_eq!(dst.initial_volume, src.initial_volume);
            assert_eq!(dst.psg_envelope, src.psg_envelope);
            assert_eq!(dst.modulation_envelope, src.modulation_envelope);
            assert_eq!(dst.tick_multiplier, src.tick_multiplier);
            assert_eq!(dst.dac, src.dac);
        }
        assert_eq!(seq.tracks[0].kind, TrackKind::Fm);
        assert_eq!(seq.tracks[1].kind, TrackKind::Psg);
    }

    #[test]
    fn a_bad_voice_refuses_the_record_instead_of_skipping_it() {
        let mut record = record();
        record.voices.push(vec![0; 24]);
        assert_eq!(
            sequence(&record, &[], &[]),
            Err(SequenceError::InvalidVoiceLength { actual: 24 })
        );
    }
}

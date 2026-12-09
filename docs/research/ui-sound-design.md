# UI sound design and hearing for Waft's app sounds

Question: how should Waft's five synthesized cues (`send`, `incoming`, `done`, `failed`, `tap`) be designed so they read as one clean, tonal family, all at the same perceived loudness? What do hearing research, loudness standards and platform guidelines say about loudness, frequency, timing, meaning and accessibility?

Researched 2026-12-09 for issue #401. This note covers sound design only. For playback mechanics, autoplay, the iOS silent switch, Android "Touch sounds", licences and haptics, see [`ui-sounds.md`](ui-sounds.md). Sources are primary: the ITU, EBU and ISO standards, peer-reviewed papers, and first-party guidelines from Apple, Google (Material), Microsoft and Samsung. Each paywalled source is marked with what I could read. Statements marked **inference** are my own reasoning from the cited facts. The loudness numbers in §1 come from a simulation I ran; nothing was played on a phone.

**Short answer:** No platform publishes a loudness target for UI sounds. Broadcast loudness meters (BS.1770 / EBU R128) can't measure sounds under 0.4 s directly: they throw away incomplete 400 ms blocks, and their 400 ms momentary window rates a 0.2 s sound about 3 dB quieter than people hear it. So measure each rendered cue with BS.1770's K-weighting and a short time window modelled on the Glasberg–Moore loudness model (about 22 ms attack, 100 ms integration), take the peak, and set each cue's gain from that. Normalise the four event cues to the same value (about −18 LUFS, Sony's figure for UI sounds on handheld devices) and put `tap` about 8–10 LU lower. Keep peaks at or below −1 dBTP. Put fundamentals at about 500–1600 Hz, keep strong partials below about 5 kHz, and keep the 2–4 kHz region moderate. Avoid fundamentals below about 400 Hz: small speakers don't reproduce them. Use a 2–5 ms attack: crisp, but no click. Pre-render the buffers so a tap sounds within 20–70 ms of the touch. Rising lines mean start or success, falling lines mean end or failure. End `done` on the tonic. Tell the cues apart by rhythm and contour, not by pitch or loudness alone. Use one timbre, key and reverb for all five. Never let a sound be the only signal.

## 1. Perceived loudness of short sounds

### What the standards measure

- **ITU-R BS.1770-5 (2023).** The algorithm has four stages: K-weighting, mean square per channel, channel-weighted sum, and "gating of 400 ms blocks (overlapping by 75%)" with an absolute gate "at −70 LKFS" and a relative gate "at −10 dB" below the first result ([BS.1770-5, Annex 1](https://www.itu.int/dms_pubrec/itu-r/rec/bs/R-REC-BS.1770-5-202311-I!!PDF-E.pdf)). Loudness is `−0.691 + 10·log10(Σ Gᵢ·zᵢ)` in LKFS (eq. 2). K-weighting is two biquads. The first is a high shelf that models the head as a rigid sphere. The second is a high-pass. The standard gives coefficients for 48 kHz (Tables 1–2):
  - stage 1: b = 1.53512485958697, −2.69169618940638, 1.19839281085285; a₁ = −1.69065929318241, a₂ = 0.73248077421585
  - stage 2: b = 1, −2, 1; a₁ = −1.99004745483398, a₂ = 0.99007225036621

  Other sample rates "will require different coefficient values". The standard also says "Incomplete gating blocks at the end of the measurement interval are not used". So a 0.2 s sound measured on its own has **no** gating block, and integrated loudness is undefined unless you pad it with silence.
- **EBU Tech 3341 (2023), "EBU Mode".** Momentary loudness uses "a sliding rectangular time window of length 0.4 s", short-term uses 3 s, and neither is gated ([Tech 3341 §2](https://tech.ebu.ch/docs/tech/tech3341.pdf)). The EBU notes that "a time-constant smaller than 0.4 s might be preferable", and allows other windows if the meter says it is not in EBU Mode.
- **EBU R128 (2023).** Programmes are normalised to −23.0 LUFS, with a maximum true peak of −1 dBTP ([R128](https://tech.ebu.ch/docs/r/r128.pdf)). R128 notes that "LUFS" and "LKFS" are the same unit. Loudness Range "is not recommended" for programmes shorter than 1 minute.

**Is BS.1770 valid under about 1 s?** It was built and tested on programme material. The 400 ms window is longer than the ear's own integration time (next section), so it under-reads short sounds. My simulation (below) puts the error at about 3 dB for a 0.2 s tone and 6 dB for a 0.1 s tone. Its frequency weighting is still a sensible, standard choice for a short sound. Its time handling is not.

### How the ear integrates loudness over time

- At threshold, normal listeners' "thresholds decrease by about 8 to 10 dB per decade of duration" for tones from 2–15 ms up to 500 ms ([Florentine, Fastl & Buus 1988, JASA 84:195](https://doi.org/10.1121/1.396964); I read the abstract).
- Above threshold, loudness matches between 5 ms and 200 ms tones show that temporal integration "varied nonmonotonically with level and was largest at moderate levels", with no consistent effect of frequency ([Buus, Florentine & Poulsen 1999, JASA 105:3464](https://doi.org/10.1121/1.424673), confirming [Florentine, Buus & Poulsen 1996, JASA 99:1633](https://doi.org/10.1121/1.415236); abstracts only, the papers are paywalled).
- The Glasberg–Moore time-varying loudness model, now ISO 532-3, smooths instantaneous loudness in two stages, each like an automatic gain control. Short-term loudness ("a syllable in speech or a single note") uses α = 0.045 (attack) and 0.02 (release) per 1 ms frame. Long-term loudness uses α = 0.01 and 0.0005 ([Moore, Glasberg, Varathanathan & Schlittenlacher 2016, _Trends in Hearing_ 20](https://doi.org/10.1177/2331216516682698), open access, read in full). Converted with τ = −1 ms / ln(1 − α), that is about **22 ms attack and 50 ms release** for short-term loudness, and **100 ms attack and 2 s release** for long-term loudness. The attack value "was chosen to give reasonable predictions of the variation of loudness with duration". For transient sounds, "the maximum value of the long-term loudness has been shown to give slightly more accurate predictions of judged overall loudness" than the mean.

### The loudness models in ISO 532

- [ISO 532-1:2017](https://www.iso.org/standard/63077.html) (Zwicker) has one method for stationary sounds and one for "arbitrary non-stationary (time-varying) sounds". ISO itself says "a model of time-varying loudness is preferable".
- ISO 532-2:2017 (Moore–Glasberg) covers stationary sounds ([Moore et al. 2016](https://doi.org/10.1177/2331216516682698) cites it as ISO 532-2, 2016).
- [ISO 532-3:2023](https://www.iso.org/standard/69856.html) (Moore–Glasberg–Schlittenlacher) covers time-varying sounds. According to its abstract, the calculation's source code is published with the standard as informative. The standards are paywalled; I read only the abstracts.

These models are the reference for a 0.2 s tick against a 2 s chime. They are too heavy to run in the app, but they can check Waft's simpler meter offline.

### Equal-loudness contours

- [ISO 226:2023](https://www.iso.org/standard/83117.html) gives the sound pressure levels at which pure tones from 20 Hz to 12.5 kHz sound equally loud to "otologically normal persons in the age range from 18 years to 25 years". The tables are paywalled; I read the abstract. The contours rest on [Suzuki & Takeshima 2004, JASA 116:918](https://doi.org/10.1121/1.1763601). That paper found the older Robinson–Dadson contours off by "as large as 14 dB", mostly below 500 Hz (abstract).
- **Inference.** K-weighting is a rough, level-independent stand-in for these contours: it rates low frequencies down and frequencies above about 2 kHz up. In my simulation, a 4 kHz tone reads 3.3 dB louder than a 1 kHz tone at the same amplitude, and a 300 Hz tone 0.8 dB quieter. It doesn't model the full contour shape, so a final check by ear is still needed.

### Level targets from platforms and game audio

- **Sony ASWG-R001 (2013)**, from Sony Worldwide Studios' Audio Standards Working Group: home consoles −24 ±2 LKFS and portable devices −18 ±2 LKFS. Audio "within an icon or thumbnail designed to be played within the Xross Media Bar ... or any future graphical user interface" should measure "a maximum of −24 LKFS for home-based systems and a maximum of −18 LKFS for portable systems", and true peak should not exceed −1 dBTP ([ASWG-R001 v1.10](https://gameaudiopodcast.com/ASWG-R001.pdf); a copy hosted by a podcast site, not by Sony, though the text names the group and its contact). This is the only published loudness number for UI sounds that I found.
- **Apple, Material, Microsoft and Samsung publish no LUFS or dB target for UI sounds** (pages in §5). Microsoft's `ElementSoundPlayer.Volume` is relative: in-app sounds "cannot get louder than the system volume" ([Microsoft Learn: Sound](https://learn.microsoft.com/en-us/windows/apps/design/style/sound)). I found no public Xbox loudness requirement.

### What my simulation showed

I ran 1 kHz tones with 5 ms raised-cosine ramps at 48 kHz through two meters, relative to a 2 s tone. "Meter" is the recipe in §7: K-weighting, then 22/50 ms smoothing, then 100 ms/2 s smoothing, then the peak. "Momentary" is the EBU 400 ms sliding-window maximum.

| Duration | Meter (dB) | Momentary (dB) |
| -------- | ---------- | -------------- |
| 20 ms    | −9.7       | −14.6          |
| 50 ms    | −5.4       | −9.6           |
| 100 ms   | −2.8       | −6.3           |
| 200 ms   | −1.0       | −3.1           |
| 300 ms   | −0.3       | −1.3           |
| ≥ 0.5 s  | 0.0        | 0.0            |

The meter falls about 7–9 dB per decade below 100 ms and is almost flat above 200 ms. That matches the integration data above. The momentary maximum penalises everything shorter than 0.4 s by `10·log10(0.4/d)`, so it would make Waft's 0.2 s tick about 2 dB too loud once normalised. These numbers come from my own script on synthetic tones, not from a listening test.

## 2. Frequency choices

- **Where hearing is most sensitive.** ISO 226 and Suzuki & Takeshima set the contours (above). Sensitivity falls steeply below about 500 Hz, and the largest revisions to the old contours were there.
- **The earcon range.** "The maximum pitch used should be no higher than 5kHz (four octaves above C3) and no lower than 125Hz–150Hz (the octave of C4) so that the sounds are not easily masked and are within the hearing range of most listeners". This comes from Brewster, Wright & Edwards, citing Patterson ([McGookin & Brewster, "Earcons", ch. 14 of _The Sonification Handbook_, 2011, Table 14.2](https://sonification.de/handbook/download/TheSonificationHandbook-chapter14.pdf); read in full).
- **Small speakers.** Phone micro-speakers are weak in the low hundreds of hertz. One optimisation paper reports a 5 dB gain "at 200 Hz" from adding a passive radiator to a micro speaker box for portable devices ([Archives of Acoustics 2017](https://doi.org/10.1515/aoa-2017-0078); abstract only). **Unverified:** I found no open measurement giving a typical low-frequency cutoff for phone or laptop speakers. The 400–500 Hz floor in the recipe is a safety margin above the ranges these papers work on. Check it by playing the cues on a real phone and laptop.
- **Harshness in 2–4 kHz.** Material: "Bright sound has more high-frequency content, giving it a louder presence"; "Use softer, quieter timbres for low-priority sounds"; "Use bright timbres for important notifications" ([Material 2: Sound attributes](https://m2.material.io/design/sound/sound-attributes.html)). K-weighting already rates this region up (+3.3 dB at 4 kHz in my test). **Inference:** strong partials at 2–4 kHz make a cue louder and more piercing at the same meter reading, so keep them moderate, roll them off over the decay, and use brightness to give priority rather than raising the level.
- **Age-related loss.** In a sample of 10,681 Japanese adults (clinic patients with no ear disease), thresholds "were progressively higher in older age groups at all frequencies, and were disproportionately higher at frequencies >2000 Hz". From the teens through the 50s, thresholds at 1–4 kHz "tended to deteriorate" ([Wasano, Kaga & Ogawa 2021, _Lancet Reg. Health West. Pac._ 9:100131](https://doi.org/10.1016/j.lanwpc.2021.100131); open access, read in full). ISO 7029:2017 gives the reference statistics for ages 18–80 from 125 Hz to 8 kHz ([ISO 7029](https://www.iso.org/standard/42916.html); abstract only). Consequence: a tick that relies on content above about 6–8 kHz will be faint or silent for many older users. Keep each cue's pitch in its fundamental and lower partials.

## 3. Timing and envelopes

- **Attack.** Material: "A softer attack is more ambient. A sharper attack is more energetic"; "A short decay feels small and fast. A longer decay feels large and slow" ([Sound attributes](https://m2.material.io/design/sound/sound-attributes.html)). Edworthy et al. found that "amplitude envelope shape" and "delayed harmonics" change perceived urgency ([Edworthy, Loxley & Dennis 1991, _Human Factors_ 33:205](https://doi.org/10.1177/001872089103300206); abstract only). **Inference (basic signal processing, not from a perception study):** a 0 ms onset is a step, which spreads energy across the spectrum and is heard as a click. A raised-cosine attack of a few milliseconds removes the click and still sounds immediate. The simulation used 5 ms.
- **Latency for tap feedback.** Kaaresoja, Brewster & Lantz's guideline for touchscreen buttons is "audio feedback latency between 20 and 70 ms". Perceived quality "dropped significantly between latency conditions 70 and 100 ms" for audio ([_ACM TAP_ 11(2), 2014](https://doi.org/10.1145/2611387); [author PDF](http://www.dcs.gla.ac.uk/~stephen/papers/TAP%20-%20kaaresoja.pdf), read in full). Web Audio output latency counts against this budget, so synthesizing on tap is risky. Render each buffer once at start-up.
- **Durations.** Material: primary UX sounds "occur more frequently than other sounds in the UI ... they should be suitable for being played often", and should be "simple and understated". Secondary sounds "inform users of state changes" ([Material 2: Applying sound to UI](https://m2.material.io/design/sound/applying-sound-to-ui.html)). Samsung: keyboard sounds are "played quickly and repeatedly", and "Auditory fatigue is minimized by carefully considering the frequency and length of each sound" ([One UI: Sound](https://developer.samsung.com/one-ui/sound-and-haptic/sound.html)). Neither gives numbers. The ranges in §7 are my synthesis of these sources and the integration data.
- **Gaps.** For separate earcons played in sequence, "gaps of at least 0.1 second should be introduced", and concurrent earcons need "at least 300ms" between start times ([Sonification Handbook ch. 14, Table 14.2](https://sonification.de/handbook/download/TheSonificationHandbook-chapter14.pdf)). This applies when two Waft cues fire together, for example `done` straight after `tap`.

## 4. Meaning

- **Earcons and auditory icons.** Blattner, Sumikawa & Greenberg defined earcons, abstract structured musical messages ([_HCI_ 4(1), 1989](https://doi.org/10.1207/s15327051hci0401_1)). Gaver proposed auditory icons, everyday sounds that stand for events ([_HCI_ 2(2), 1986](https://doi.org/10.1207/s15327051hci0202_3); [SonicFinder, _HCI_ 4(1), 1989](https://doi.org/10.1207/s15327051hci0401_3)). These papers are paywalled; I read about them in the Handbook chapter. Waft's tonal cues are earcons. Material describes the same split: skeuomorphic versus abstract sounds ([Applying sound to UI](https://m2.material.io/design/sound/applying-sound-to-ui.html)).
- **Brewster's guidelines** (from [Brewster, Wright & Edwards 1993, CHI](https://doi.org/10.1145/169059.169179), via [Handbook Table 14.2](https://sonification.de/handbook/download/TheSonificationHandbook-chapter14.pdf)):
  - "Musical timbre should be used rather than sinusoidal tones."
  - "Rhythms used should be as different as possible. Combining rhythm with pitch is effective."
  - "Complex intra-Earcon pitch structures are effective in differentiating Earcons if used along with rhythm or another parameter."
  - Register: "If listeners must make absolute judgments, then register should not be used."
  - "Intensity should not be used on its own to differentiate Earcons. Listeners are poor at making judgments in loudness."
  - The chapter adds: avoid "the use of pitch as the sole means of encoding information".
- **Direction.** Material: "Upward motion commonly indicates starting, openness, positivity, or assurance. Downward motion commonly indicates ending or closedness. Repetition commonly indicates thinking, waiting, or lack of progress". Also: "Use unresolved melodies with caution as it can make things sound ambiguous" and "Create melodies that are simple, intuitive, and don't distract from an interaction" ([Sound attributes](https://m2.material.io/design/sound/sound-attributes.html)).
- **Major and minor.** "The spectra of major intervals are more similar to spectra found in excited speech, whereas the spectra of particular minor intervals are more similar to the spectra of subdued speech" ([Bowling et al. 2010, JASA 127:491](https://doi.org/10.1121/1.3268504); abstract).
- **Consonance and roughness.** Plomp & Levelt tied consonance to critical bandwidth: two tones sound rough when they fall within one critical band ([JASA 38:548, 1965](https://doi.org/10.1121/1.1909741); paywalled, not read; claim from its widely reproduced result). Later work found that how closely a chord's spectrum fits one harmonic series (its harmonicity) predicts perceived consonance ([McDermott, Lehr & Oxenham 2010](https://doi.org/10.1016/j.cub.2010.04.019), as summarised in [Bones et al. 2014, _Neuropsychologia_ 58:23](https://doi.org/10.1016/j.neuropsychologia.2014.03.011); abstract). **Inference:** use harmonic or near-harmonic partials and consonant intervals (octave, fifth, fourth, thirds, sixths). Keep strong partials of overlapping notes apart, or let the first note decay before the next one starts.
- **Urgency.** "Fundamental frequency, harmonic series, amplitude envelope shape, and delayed harmonics", and "speed, rhythm, pitch range, and melodic structure", all change perceived urgency ([Edworthy et al. 1991](https://doi.org/10.1177/001872089103300206)). [Suied, Susini & McAdams 2008](https://doi.org/10.1037/1076-898x.14.3.201) measured urgency with reaction times (not read). **Inference:** `incoming` can be slightly faster and brighter than `done`. `failed` should be slower and lower, so it reads as "that didn't work", not as an alarm.
- **Family consistency.** Samsung: "A consistent style of sound is provided for notifications, charging, changing the sound mode, and battery warnings which help users recognize the product and brand". Also: "The sine waveform is used to provide a soft and clean feel" ([One UI: Sound](https://developer.samsung.com/one-ui/sound-and-haptic/sound.html)). Material: sounds "should work like a well-coordinated orchestra" ([About sound](https://m2.material.io/design/sound/about-sound.html)). Samsung's brand melody is built from scale degrees ("do-sol-mi-re") and reused in "different versions" ([Samsung Design System: Sound](https://developer.samsung.com/design-system/sound)). One key and one timbre, with a different contour and rhythm for each cue, is the same idea.
- **Annoyance and fatigue.** Material: "Limit the frequency of decorative sound to reduce user fatigue"; "Use decorative sound sparingly". Its principle "Reassuring" asks for sound that creates "a sense of comfort and security – only calling for action when needed" ([Material 2](https://m2.material.io/design/sound/applying-sound-to-ui.html), [About sound](https://m2.material.io/design/sound/about-sound.html)). Samsung: "To avoid irritating users, sounds should only be used when necessary". Material on effects: reverb and delay "should be used sparingly".

## 5. What the platform guidelines say

- **Apple HIG, [Playing audio](https://developer.apple.com/design/human-interface-guidelines/playing-audio).** In silent mode people "want to silence nonessential sounds, such as keyboard clicks, sound effects, game soundtracks, and other audible feedback". "People expect their volume settings to affect all sound in the system — including music and in-app sound effects". "Your app can adjust relative, independent volume levels to achieve a great mix of audio, but the system volume always governs the final output". "Don't make people stop listening to music from another app if you don't need to." The _Ambient_ category "Responds to the silence switch. Mixes with other sounds." [Feedback](https://developer.apple.com/design/human-interface-guidelines/feedback): "when you provide feedback using color, text, sound, and haptics, people can receive it whether they silence their device, look away from the screen, or use VoiceOver."
- **Material 2, Sound** ([About](https://m2.material.io/design/sound/about-sound.html), [Attributes](https://m2.material.io/design/sound/sound-attributes.html), [Applying](https://m2.material.io/design/sound/applying-sound-to-ui.html)). Principles: "Informative", "Honest", "Reassuring". "Tonal sounds work best to communicate personality, emotion, and state changes, whereas atonal sounds better support motion transitions and express a sense of haptic feedback." Hero sounds "express a sense of success, accomplishment, or reward". "Alerts use brighter timbres and energetic composition to draw attention". Material 3 has no sound section.
- **Microsoft, [Sound in Windows apps](https://learn.microsoft.com/en-us/windows/apps/design/style/sound).** "Sound can be an effective user interface element for people with visual disabilities." In-app sounds "cannot get louder than the system volume". The _Invoke_ sound plays "when a user invokes a control through a tap/click/enter/space". Show/Hide sounds go with overlays, and MoveNext/MovePrevious with navigation. Each sound has one job.
- **Samsung, [One UI: Sound](https://developer.samsung.com/one-ui/sound-and-haptic/sound.html).** "One UI sounds are designed considering the type and importance of information, the frequency and register of the sound, and the environment and situation where the sound will be heard. This minimizes auditory fatigue". "Feedback sounds respond instantly to user actions". One UI also uses "different sounds for general input and cancel/delete actions".

## 6. Accessibility

- **Never use sound alone.** Apple: "Your interface doesn't rely on any single method to convey information". "Use haptics in addition to audio cues ... such as a success chime, error sound". "Augment audio cues with visual cues" ([HIG Accessibility](https://developer.apple.com/design/human-interface-guidelines/accessibility)). WCAG 2.2 SC 1.3.3 says instructions must not rely solely on sensory characteristics such as sound ([W3C](https://www.w3.org/TR/WCAG22/#sensory-characteristics)). Every Waft cue already comes with a visual state change. Keep it that way.
- **Respect mute and volume.** See the Apple quotes above. How Waft does this on each platform (Ambient session, the Android touch-sounds setting, a Waft toggle) is in [`ui-sounds.md` §3](ui-sounds.md#3-how-to-play-short-ui-sounds).
- **Hearing loss.** Listeners with cochlear loss vary widely in temporal integration, and steep high-frequency losses showed "larger-than-normal maximal amounts of temporal integration (40 to 50 dB)" ([Buus et al. 1999](https://doi.org/10.1121/1.424673)). That means short, high ticks are the cues most likely to vanish. Carrying pitch in 0.5–2 kHz partials (§2) and pairing cues with haptics (Apple) covers most users.

## 7. Recipe for Waft

**Loudness target and how to measure it in code**

- Render each cue once with `new OfflineAudioContext(1, Math.ceil(48000 * (dur + 0.5)), 48000)`. Rendering at 48 kHz lets the BS.1770 coefficients be used as published. Add 0.5 s of silence so the tail and smoothers settle.
- Meter (Waft's own approximation, not a standard):
  1. Run the two K-weighting biquads from §1 over the samples.
  2. Square them.
  3. Smooth with an asymmetric one-pole: attack 22 ms, release 50 ms.
  4. Smooth that again: attack 100 ms, release 2 s.
  5. Take the peak `P`. Then `L = −0.691 + 10·log10(P)` in LUFS.

  These time constants are the Glasberg–Moore / ISO 532-3 values, applied to K-weighted power instead of specific loudness. On tones this reads −1.0 dB at 200 ms and −2.8 dB at 100 ms (table in §1).

  ```ts
  // one pole per sample: s += (p > s ? aA : aR) * (p - s), with a = 1 - Math.exp(-1 / (fs * tau))
  const gain = 10 ** ((TARGET - L) / 20)
  ```
- **Targets:** `send`, `incoming`, `done` and `failed` at **−18 LUFS ±0.5 LU** on this meter. −18 is ASWG's handheld figure; ±0.5 LU is R128's programme tolerance, borrowed. `tap` at **−27 LUFS**, 9 LU lower and within the 8–10 LU range. That keeps today's 0.3 versus 0.12 gain step (about 8 dB) on a measured basis. Keep sample peaks at or below −1 dBFS (a stand-in for −1 dBTP; check with 4× oversampling if a cue is near it).
- Compute the gains in a unit test or at start-up, and assert that the five measured values sit within ±0.5 LU of their targets.
- Then listen to the cues on a phone speaker and on a laptop speaker. Trim at most ±1 LU per cue by ear, since K-weighting misses some of the contour shape. Write each trim down next to the cue.
- Optional check: run the rendered buffers through the ISO 532-3 reference code offline and compare the peak long-term loudness levels.

**Frequency**

- Fundamentals between 500 and 1600 Hz (about C5 to G6), so that all five cues sit within two octaves in one key. No fundamental below about 400 Hz (small speakers; unverified cutoff, see §2).
- Partials: harmonic or close to harmonic, with most energy in the first 3–5 partials. Keep everything above 5 kHz at least 20 dB down (Brewster's 5 kHz ceiling, and age-related loss). Keep the 2–4 kHz partials moderate, and let them decay faster than the fundamental so the attack is bright and the tail is soft.
- `tap` can sit higher, with a 1.5–3 kHz fundamental, if it stays below 5 kHz.

**Envelope and duration per cue**

| Cue        | Notes | Attack  | Total length incl. tail      | Contour and interval                                                      | Character                                  |
| ---------- | ----- | ------- | ---------------------------- | ------------------------------------------------------------------------- | ------------------------------------------ |
| `tap`      | 1     | 1–3 ms  | 40–100 ms, no audible reverb | single pitched pluck                                                      | quiet, muted, the same voice as the others |
| `send`     | 2     | 2–5 ms  | 250–500 ms                   | **up** a perfect 4th or 5th                                               | "starting / going out"                     |
| `incoming` | 2–3   | 2–5 ms  | 600 ms–1.2 s                 | rising, quicker rhythm, brightest timbre of the set                       | asks for attention without alarm           |
| `done`     | 2–3   | 2–5 ms  | 500 ms–1.0 s                 | **up** a major-triad shape (3rd → 5th or octave), **ending on the tonic** | resolved, rewarding                        |
| `failed`   | 2     | 5–10 ms | 300–700 ms                   | **down** a minor 3rd or major 2nd, lower register, duller timbre          | closed, calm, not an alarm                 |

- Within a cue, start notes 70–150 ms apart, and let each decay rather than stop. Between cues that fire back to back, leave at least 100 ms. Leave at least 300 ms between starts if they overlap (Handbook Table 14.2).
- Reverb: one shared short room, wet signal below the dry by at least 12 dB, tail inaudible within about 1 s (Material: "sparingly"). The 12 dB and 1 s figures are my own starting points; confirm them by ear.
- Make every cue differ from the others in **rhythm and contour**: `send` has two even notes going up; `incoming` has three quicker notes; `done` has two notes and a held tonic; `failed` has two notes going down. Don't make pitch alone or loudness alone the difference.

**Family rules**

- One timbre for all five, for example the same FM or additive bell or marimba-like voice; Brewster says musical timbre beats pure sine. One key (a shared tonic). One reverb. Consonant intervals only.
- `tap` is the same voice with a shorter decay and less brightness, so it sounds like the family's quietest member, not a separate click.
- Pre-render all buffers at start-up so the tap plays within the 20–70 ms latency window. Don't play the same event cue twice within about 1 s; the existing "play once" rule in `EventSounds.tsx` already handles a multi-recipient send.
- Every cue keeps its visual state change, and on phones its haptic. Follow the mute and volume behaviour in `ui-sounds.md`.

## 8. What Waft shipped (issue #401)

- **Voice:** a plucked nylon string (Karplus-Strong), chosen by ear from eleven voices, all following §7. The owner rejected the bright glass and bell voices and every sampled click.
- **Source:** `scripts/ui-sounds.mjs` renders the five files in `public/sounds` and measures the encoded MP3s again. It fails if one is more than 0.5 LU off target or peaks above −1 dBFS. To change a sound, edit the script and rerun it.
- **Levels:** the files hold the §7 targets (events −18, `tap` −27, on the meter above). `src/lib/sounds.ts` plays all of them at one gain, 0.4, which puts the events near −26 LUFS. The Kenney sounds played at −21 to −33 LUFS, and `tap` at −41, so −18 at full gain would have been 8–15 dB louder than before. Raise `GAIN` if they turn out too quiet on phones.

## What I could not read or check

- ISO 226:2023, ISO 532-1/-2/-3 and ISO 7029: abstracts only (paywalled).
- Plomp & Levelt 1965, Florentine et al. 1996, Gaver 1986/1989, Blattner et al. 1989, Brewster et al. 1993, Suied et al. 2008 and McDermott et al. 2010: paywalled. I used their abstracts, or the open Handbook chapter and later papers that describe them, as noted inline.
- Fastl & Zwicker's _Psychoacoustics_ (sharpness and roughness models): not read, so not cited.
- Typical low-frequency cutoffs of phone and laptop speakers: no open primary measurement found. Measure on the target devices.
- The meter in §7 was checked only on synthetic tones in a Python simulation, not against ISO 532-3 or a listening test.

// Whether saved radio songs that failed to play are marked "Needs a source" (the shared setting
// `markUnplayableRadioSongs`, off by default). The app mirrors the setting here so list rows can read it.
export const radioMarking = $state({ on: false });

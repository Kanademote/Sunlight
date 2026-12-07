.pragma library

function text(translatedText) {
    // Keep upstream proper nouns such as "Moonlight Internet Hosting Tool"
    // intact while applying Sunlight's product name in translated UI.
    return translatedText.replace(/Moonlight(?! Internet Hosting Tool)/g, "Sunlight")
}

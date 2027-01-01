//! Búsqueda de chats por título y carpeta.

/// Minúsculas y sin tildes, para que «sesion» encuentre «Sesión».
pub fn fold(text: &str) -> String {
    text.chars()
        .flat_map(char::to_lowercase)
        // Tildes sueltas, como las que escribe macOS.
        .filter(|c| !('\u{0300}'..='\u{036F}').contains(c))
        .map(|c| match c {
            'á' | 'à' | 'â' | 'ä' | 'ã' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'ö' | 'õ' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ñ' => 'n',
            'ç' => 'c',
            c => c,
        })
        .collect()
}

/// Indica si el texto contiene todas las palabras buscadas, en cualquier orden.
/// `query` ya debe venir de [`fold`].
pub fn matches(query: &str, text: &str) -> bool {
    let text = fold(text);
    query.split_whitespace().all(|word| text.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_case_accents_and_word_order() {
        assert!(matches(&fold("SESION ingenieria"), "Ingeniería inversa de la sesión"));
        assert!(matches(&fold("Sesión"), "sesion"));
        assert!(matches(&fold("sesion"), "Sesio\u{301}n"));
        assert!(!matches(&fold("sesion ram"), "Sesión"));
        assert!(matches("", "cualquiera"));
    }
}

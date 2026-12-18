//! Fontes embutidas no binário (Inter e JetBrains Mono, SIL OFL 1.1).
//!
//! Origem, versão e licença em `fonts/README.md`. Os TTFs não podem ser modificados (a OFL proíbe
//! distribuir versões alteradas com o nome reservado). O PDF sai com a mesma tipografia em macOS,
//! Windows e Linux, inclusive no modo portátil, porque **nenhuma** fonte do sistema é consultada.

use std::sync::OnceLock;

use typst::foundations::Bytes;
use typst::text::{Font, FontBook};
use typst::utils::LazyHash;

/// Arquivos TTF embutidos. A ordem define o índice de fonte visto pelo `World::font`.
const FONT_FILES: [&[u8]; 6] = [
    include_bytes!("../../fonts/Inter-Regular.ttf"),
    include_bytes!("../../fonts/Inter-Medium.ttf"),
    include_bytes!("../../fonts/Inter-Bold.ttf"),
    include_bytes!("../../fonts/Inter-Italic.ttf"),
    include_bytes!("../../fonts/JetBrainsMono-Regular.ttf"),
    include_bytes!("../../fonts/JetBrainsMono-Bold.ttf"),
];

/// Livro de fontes + fontes já interpretadas, criados uma única vez por processo (o parse dos TTFs
/// é a parte cara; o `World` só empresta referências).
pub(crate) struct EmbeddedFonts {
    pub(crate) book: LazyHash<FontBook>,
    pub(crate) fonts: Vec<Font>,
}

/// Fontes embutidas, inicializadas sob demanda e compartilhadas entre renderizações.
pub(crate) fn embedded() -> &'static EmbeddedFonts {
    static FONTS: OnceLock<EmbeddedFonts> = OnceLock::new();
    FONTS.get_or_init(|| {
        let fonts: Vec<Font> = FONT_FILES
            .iter()
            .flat_map(|data| Font::iter(Bytes::new(*data)))
            .collect();
        EmbeddedFonts {
            book: LazyHash::new(FontBook::from_fonts(&fonts)),
            fonts,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_six_embedded_fonts_parse() {
        let embedded = embedded();
        assert_eq!(
            embedded.fonts.len(),
            FONT_FILES.len(),
            "todo TTF embutido deve ser reconhecido pelo Typst"
        );
        let families: std::collections::BTreeSet<String> = embedded
            .fonts
            .iter()
            .map(|f| f.info().family.clone())
            .collect();
        assert!(families.contains("Inter"), "famílias: {families:?}");
        assert!(
            families.contains("JetBrains Mono"),
            "famílias: {families:?}"
        );
    }
}

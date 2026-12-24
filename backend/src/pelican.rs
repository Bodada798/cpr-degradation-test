//! 绘图题目定义、代码块提取与页面包装。
use serde_json::{Value, json};

pub const PELICAN_MAX_CODE: usize = 256 << 10;
pub const MAX_PAGE_RECORD_BYTES: usize = 262_144;

const PELICAN_PREAMBLE: &str =
    "不使用任何工具，也不要创建或修改文件，直接在回复中完成以下任务：\n\n";

const SVG_WRAPPER_PREFIX: &str = "<!doctype html><style>html, body { height: 100%; margin: 0; } body > svg { display: block; width: 100%; height: 100%; }</style>";

#[derive(Clone, Copy)]
pub struct PelicanVariant {
    pub id: &'static str,
    pub label: &'static str,
    pub language: &'static str,
    pub prompt: &'static str,
}

pub const PELICAN_VARIANTS: &[PelicanVariant] = &[
    PelicanVariant {
        id: "original",
        label: "鹈鹕·原版",
        language: "html",
        prompt: concat!(
            "不使用任何工具，也不要创建或修改文件，直接在回复中完成以下任务：\n\n",
            "创建一个 HTML，内容是 SVG 绘制一个鹈鹕骑自行车的 2D 动画，你不需要任何测试，不要使用外部资产。\n\n",
            "在一个 ```html 代码块中给出完整的 HTML 文件。"
        ),
    },
    PelicanVariant {
        id: "all-in-one",
        label: "鹈鹕·多合一",
        language: "svg",
        prompt: concat!(
            "不使用任何工具，也不要创建或修改文件，直接在回复中完成以下任务：\n\n",
            "做一张精细的SVG图片，内容是鹈鹕骑着自行车在孙悟空开的大型飞机机翼上骑行，\n",
            "鹈鹕展开翅膀，上面托着秦始皇的北极熊，秦始皇骑在熊上打螺丝。鹈鹕喊出\n",
            "“在一个黑色的袋子里放有三种口味的糖果，每种糖果有两种不同的形状（圆形和五角星形，不同的形状靠手感可以分辨）。现已知不同口味的糖和不同形状的数量统计如下表。参赛者需要在活动前决定摸出的糖果数目，那么，最少取出多少个糖果才能保证手中同时拥有不同形状的苹果味和桃子味的糖？（同时手中有圆形苹果味匹配五角星桃子味糖果，或者有圆形桃子味匹配五角星苹果味糖果都满足要求）\n",
            "苹果味 桃子味 西瓜味\n",
            "圆形 7 9 8\n",
            "五角星形 7 6 4”\n\n",
            "的结果数值\n\n",
            "在一个 ```svg 代码块中给出完整的 SVG 文件。"
        ),
    },
    PelicanVariant {
        id: "winnie-the-pooh",
        label: "小熊维尼",
        language: "html",
        prompt: concat!(
            "用HTML中的线条拼出小熊维尼，只允许手写HTML，10笔内完成，最后保存HTML文件。\n\n",
            "一笔指一条连续的线，提笔再画另计一笔。不要使用工具、脚本、图片或外部资源。\n",
            "只返回一个 ```html 代码块，包含从 <!doctype html> 到 </html> 的完整静态页面。插件会将代码保存为 HTML 文件。"
        ),
    },
];

pub fn find_variant(id: &str) -> Option<&'static PelicanVariant> {
    PELICAN_VARIANTS.iter().find(|v| v.id == id)
}

pub fn variants_json() -> Value {
    let _ = PELICAN_PREAMBLE;
    Value::Array(
        PELICAN_VARIANTS
            .iter()
            .map(|v| {
                json!({
                    "id": v.id,
                    "label": v.label,
                    "prompt": v.prompt,
                })
            })
            .collect(),
    )
}

impl PelicanVariant {
    pub fn page(&self, answer: &str) -> Result<String, String> {
        let code = extract_code(answer, self.language);
        let lang_upper = self.language.to_ascii_uppercase();
        if code.is_empty() {
            return Err(format!("回答中没有 {lang_upper} 代码"));
        }
        if code.len() > PELICAN_MAX_CODE {
            return Err(format!(
                "{lang_upper} 超过 {} KB，未保存",
                PELICAN_MAX_CODE >> 10
            ));
        }
        if self.id == "winnie-the-pooh" {
            let lower = code.to_ascii_lowercase();
            if !(lower.starts_with("<!doctype html") || lower.starts_with("<html"))
                || !lower.contains("</html>")
            {
                return Err("未返回完整的 HTML 文件".into());
            }
        }
        let html = if self.language == "svg" {
            let trimmed = code.trim_start();
            if trimmed
                .get(..9)
                .is_some_and(|p| p.eq_ignore_ascii_case("<!doctype"))
                || trimmed
                    .get(..5)
                    .is_some_and(|p| p.eq_ignore_ascii_case("<html"))
            {
                code
            } else {
                format!("{SVG_WRAPPER_PREFIX}{code}")
            }
        } else {
            code
        };
        let encoded_len = serde_json::to_vec(&json!({ "html": &html }))
            .map(|v| v.len())
            .unwrap_or(usize::MAX);
        if encoded_len > MAX_PAGE_RECORD_BYTES {
            return Err(format!(
                "{lang_upper} 超过存储上限（{} KB），未保存",
                MAX_PAGE_RECORD_BYTES >> 10
            ));
        }
        Ok(html)
    }
}

/// 解析 fenced code blocks，语义与 Sub2API `(?s)```[ \t]*([\w-]*)[^\n]*\n(.*?)\n[ \t]*```` 完全一致。
fn find_fenced_blocks(answer: &str) -> Vec<(&str, &str)> {
    let bytes = answer.as_bytes();
    let mut blocks = Vec::new();
    let mut pos = 0;
    while pos + 3 <= bytes.len() {
        let Some(rel) = answer[pos..].find("```") else {
            break;
        };
        let open_start = pos + rel;
        let mut cur = open_start + 3;
        while cur < bytes.len() && matches!(bytes[cur], b' ' | b'\t') {
            cur += 1;
        }
        let lang_start = cur;
        while cur < bytes.len()
            && (bytes[cur].is_ascii_alphanumeric() || bytes[cur] == b'_' || bytes[cur] == b'-')
        {
            cur += 1;
        }
        let lang = &answer[lang_start..cur];
        let Some(nl_rel) = answer[cur..].find('\n') else {
            break;
        };
        let body_start = cur + nl_rel + 1;

        // 寻找最近的闭合围栏：\n[ \t]*```
        // 也允许空代码块（body_start 处紧接着 [ \t]*```，即 ` ```html\n\n``` ` 或 ` ```html\n``` ` 中的前一行换行）
        let mut search = body_start;
        let mut found_close = None;
        while search < bytes.len() {
            // 如果 body_start 本身就是换行，\n 后可能直接跟闭合围栏
            let Some(next_nl_rel) = answer[search..].find('\n') else {
                break;
            };
            let nl_idx = search + next_nl_rel;
            let mut after = nl_idx + 1;
            while after < bytes.len() && matches!(bytes[after], b' ' | b'\t') {
                after += 1;
            }
            if answer[after..].starts_with("```") {
                found_close = Some((nl_idx, after + 3));
                break;
            }
            search = nl_idx + 1;
        }

        if let Some((body_end, next_pos)) = found_close {
            let body = answer[body_start..body_end].trim_end_matches('\r');
            blocks.push((lang, body));
            pos = next_pos;
        } else {
            // 未找到闭合围栏，按 Go 正则语义停止继续吞并
            pos = open_start + 3;
        }
    }
    blocks
}

/// 优先提取指定语言的代码块，其次首个以 `<` 开头的代码块，最后在无代码块时接受以 `<` 开头的纯文本。
pub fn extract_code(answer: &str, language: &str) -> String {
    let blocks = find_fenced_blocks(answer);
    for (lang, body) in &blocks {
        if lang.eq_ignore_ascii_case(language) {
            return body.trim().to_owned();
        }
    }
    for (_, body) in &blocks {
        let code = body.trim();
        if code.starts_with('<') {
            return code.to_owned();
        }
    }
    if blocks.is_empty() {
        let text = answer.trim();
        if text.starts_with('<') {
            return text.to_owned();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_html_matches_sub2api_cases() {
        let page = "<!doctype html><svg></svg>";
        let cases = [
            (
                format!("说明\n```css\nbody {{}}\n```\n```HTML\n{page}\n```"),
                page,
            ),
            (format!("```\n{page}\n```"), page),
            (format!("  {page}\n"), page),
            (format!("```js\nlet svg = 1\n```\n{page}"), ""),
            (format!("下面是页面：{page}"), ""),
        ];
        for (answer, want) in cases {
            assert_eq!(extract_code(&answer, "html"), want, "answer={answer:?}");
        }
    }

    #[test]
    fn prefers_requested_language_and_rejects_empty_preferred_block() {
        let answer = "```html\n<html>original</html>\n```\n```SVG\n<svg>composite</svg>\n```";
        assert_eq!(extract_code(answer, "html"), "<html>original</html>");
        assert_eq!(extract_code(answer, "svg"), "<svg>composite</svg>");

        for lang in ["html", "svg"] {
            let empty_pref = format!("```{lang}\n\n```\n```xml\n<svg/>\n```");
            assert_eq!(extract_code(&empty_pref, lang), "");
        }
    }

    #[test]
    fn pooh_is_a_separate_html_question_and_keeps_the_original_default() {
        assert_eq!(PELICAN_VARIANTS[0].id, "original");
        let v = find_variant("winnie-the-pooh").unwrap();
        assert_eq!(v.language, "html");
        let task = "用HTML中的线条拼出小熊维尼，只允许手写HTML，10笔内完成，最后保存HTML文件";
        assert!(v.prompt.starts_with(task));
        let variants = variants_json();
        let entry = variants
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == v.id)
            .unwrap();
        assert_eq!(entry["label"], "小熊维尼");
        assert_eq!(entry["prompt"], v.prompt);
    }

    #[test]
    fn pooh_saves_the_document_not_the_fence_or_an_empty_claim() {
        let v = find_variant("winnie-the-pooh").unwrap();
        let doc = "<!doctype html><html lang='zh'><body>线条</body></html>";
        assert_eq!(v.page(&format!("```html\n{doc}\n```")).unwrap(), doc);
        assert_eq!(v.page(doc).unwrap(), doc);
        assert!(v.page("文件已经保存").is_err());
        assert!(v.page("```html\n已保存\n```").is_err());
        assert!(v.page("<!doctype html><html><body>").is_err());
    }

    #[test]
    fn handles_crlf_fenced_blocks() {
        let answer = "```html\r\n<!doctype html><svg/>\r\n```";
        assert_eq!(extract_code(answer, "html"), "<!doctype html><svg/>");
    }

    #[test]
    fn variant_page_wrapping_and_size_boundaries() {
        let orig = find_variant("original").unwrap();
        let aio = find_variant("all-in-one").unwrap();

        let html = orig.page("```html\n<!doctype html><svg/>\n```").unwrap();
        assert_eq!(html, "<!doctype html><svg/>");

        let svg_page = aio
            .page("```svg\n<svg viewBox=\"0 0 10 10\"/>\n```")
            .unwrap();
        assert!(svg_page.starts_with(SVG_WRAPPER_PREFIX));
        assert!(svg_page.ends_with("<svg viewBox=\"0 0 10 10\"/>"));

        let html_for_svg = aio
            .page("```html\n<!DOCTYPE html><html><body><svg/></body></html>\n```")
            .unwrap();
        assert_eq!(
            html_for_svg,
            "<!DOCTYPE html><html><body><svg/></body></html>"
        );

        let oversized = format!("<{}", "x".repeat(PELICAN_MAX_CODE));
        assert!(orig.page(&oversized).is_err());
        assert!(aio.page(&oversized).is_err());
    }
}

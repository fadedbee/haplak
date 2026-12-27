-- Callouts, boxes and sidebars, for the PDFs (LaTeX, with templates/boxes.tex) and the
-- EPUB (styled by templates/epub.css):
--
-- * A listing's callout markers, "// <1>" or "# <1>" at the end of a line, become "(1)",
--   which the numbered notes after the listing refer to. In the PDFs, a listing and its
--   notes start a new page if they'd otherwise be split, and the notes of a listing too
--   long for that are kept together, so the notes never break across a page.
-- * Fenced divs ::: tip, ::: note and ::: warning become boxes, and
--   ::: {.sidebar .rustaceans} and ::: {.sidebar .webdevs} the two kinds of sidebar, each
--   titled, with an optional title="..." after the kind's own.
-- * In the PDFs, a long code word may break after its punctuation, as LaTeX otherwise runs
--   it into the margin, or out of a table's narrow column.

local kinds = {
  tip = { title = "Tip", colour = "green!45!black" },
  note = { title = "Note", colour = "blue!45!black" },
  warning = { title = "Warning", colour = "red!60!black" },
  rustaceans = { title = "For Rustaceans", colour = "orange!70!black" },
  webdevs = { title = "For Web Developers", colour = "violet!70!black" },
}

function CodeBlock(block)
  local lines = {}
  for line in (block.text .. "\n"):gmatch("(.-)\n") do
    line = line:gsub("(//%s*)<(%d+)>%s*$", "%1(%2)"):gsub("(#%s*)<(%d+)>%s*$", "%1(%2)")
    table.insert(lines, line)
  end
  block.text = table.concat(lines, "\n")
  return block
end

-- About how many lines a block takes on the page, to reserve room for it.
local LINE = 88 -- characters in a line of text, about
local PAGE = 44 -- lines on a page, about
local function lines_of_code(block)
  local n = 0
  for line in (block.text .. "\n"):gmatch("(.-)\n") do
    n = n + math.max(1, math.ceil(#line / LINE))
  end
  return n
end
local function lines_of_notes(list)
  local n = 0
  for _, item in ipairs(list.content) do
    local text = pandoc.utils.stringify(item)
    n = n + math.max(1, math.ceil(#text / LINE)) + 0.5
  end
  return math.ceil(n)
end
local function needspace(lines)
  return pandoc.RawBlock("latex", "\\needspace{" .. lines .. "\\baselineskip}")
end

-- A listing followed by its numbered notes: keep them together where they fit on a page,
-- and the notes together always.
function Blocks(blocks)
  if not FORMAT:match("latex") then
    return nil
  end
  local out = pandoc.Blocks({})
  for i, block in ipairs(blocks) do
    local nxt = blocks[i + 1]
    if block.t == "CodeBlock" and nxt and nxt.t == "OrderedList" then
      local both = lines_of_code(block) + lines_of_notes(nxt) + 2
      if both <= PAGE then
        out:insert(needspace(both))
      end
    elseif block.t == "OrderedList" and i > 1 and blocks[i - 1].t == "CodeBlock" then
      out:insert(needspace(math.min(lines_of_notes(block) + 1, PAGE)))
    end
    out:insert(block)
  end
  return out
end

-- Inline code as pieces that LaTeX may break between, if a line has nowhere better to (the
-- penalty): after punctuation within a word, but not between two marks (`::`, `="`).
local LONG_WORD = 14 -- characters; a shorter word fits anywhere
local function breakable(code)
  local long = false
  for word in code.text:gmatch("%S+") do
    long = long or #word >= LONG_WORD
  end
  if not long then
    return nil
  end
  local out = pandoc.Inlines({})
  local rest = code.text
  while true do
    local at = rest:find("%w[%p]*[/.,:_(%[{=][%w#&\"]")
    local stop = at and select(2, rest:find("^%w%p*[/.,:_(%[{=]", at))
    if not stop or stop >= #rest then break end
    out:insert(pandoc.Code(rest:sub(1, stop), code.attr))
    out:insert(pandoc.RawInline("latex", "\\penalty5000{}"))
    rest = rest:sub(stop + 1)
  end
  out:insert(pandoc.Code(rest, code.attr))
  return out
end

-- In text and in tables' cells, but not in headings, which the PDF's outline repeats.
function Para(para)
  if FORMAT:match("latex") then
    return para:walk({ Code = breakable })
  end
end
Plain = Para

local function latex_escape(s)
  return (s:gsub("[\\{}$&#^_%%~]", function(c) return "\\" .. c end))
end

function Div(div)
  local kind
  for _, class in ipairs(div.classes) do
    if kinds[class] then kind = class end
  end
  if not kind then
    return nil
  end
  local title = kinds[kind].title
  if div.attributes.title then
    title = title .. ": " .. div.attributes.title
  end
  if FORMAT:match("latex") then
    local blocks = { pandoc.RawBlock("latex", "\\begin{haplakbox}{" .. kinds[kind].colour .. "}{" .. latex_escape(title) .. "}") }
    for _, b in ipairs(div.content) do table.insert(blocks, b) end
    table.insert(blocks, pandoc.RawBlock("latex", "\\end{haplakbox}"))
    return blocks
  end
  local heading = pandoc.Div({ pandoc.Para({ pandoc.Strong(title) }) }, { class = "box-title" })
  table.insert(div.content, 1, heading)
  div.classes:insert("box")
  return div
end

-- Replaces a code block that names a file under book/code (and an anchor in it) with that
-- file's lines, so every listing is code that compiles and is tested:
--
--   ```{.rust include="ch03/src/seed.rs" anchor="seed"}
--   ```
--
-- The lines between "ANCHOR: seed" and "ANCHOR_END: seed" (in a comment of any language)
-- are taken; other anchors' lines are left out, and the lines' common indentation is
-- removed. Without an anchor, the whole file is taken. A missing file or anchor stops the
-- build, naming it.
--
-- A file that can't hold anchors (one a tool writes for the reader, say) is cut instead
-- with `from` and `to`: from the first line starting with the text `from`, to the first
-- line after it starting with `to`, both included (so `to="done"` is the loop's end at
-- the margin, not an indented one inside it):
--
--   ```{.bash include="ch20/deploy/deploy.sh" from="for i in" to="done"}
--   ```

local code_root = (PANDOC_SCRIPT_FILE:match("(.*/)") or "./") .. "../code/"
-- The widest listing line a printed page fits (at the code font's size).
local WIDTH = 76

local function pattern(name)
  return name:gsub("%p", "%%%0") .. "%f[^%w_%-]"
end

local function anchor_lines(file, anchor, from, to)
  local f = io.open(code_root .. file, "r")
  if not f then
    error("include: no file book/code/" .. file)
  end
  local lines, inside, found = {}, anchor == nil and from == nil, anchor == nil and from == nil
  local cut = from ~= nil
  for line in f:lines() do
    if cut then
      if not found and line:sub(1, #from) == from then
        inside, found = true, true
      end
      if inside then
        table.insert(lines, line)
        if #lines > 1 and line:sub(1, #to) == to then
          inside, cut = false, false
        end
      end
    elseif anchor and line:find("ANCHOR_END:%s*" .. pattern(anchor)) then
      inside = false
    elseif anchor and line:find("ANCHOR:%s*" .. pattern(anchor)) then
      inside, found = true, true
    elseif inside and not line:find("ANCHOR:") and not line:find("ANCHOR_END:") then
      table.insert(lines, line)
    end
  end
  f:close()
  if not found and from then
    error("include: no line starting \"" .. from .. "\" in book/code/" .. file)
  elseif from and inside then
    error("include: no line starting \"" .. to .. "\" after \"" .. from .. "\" in book/code/" .. file)
  elseif not found then
    error("include: no anchor \"" .. anchor .. "\" in book/code/" .. file)
  end
  -- The common indentation, ignoring blank lines.
  local indent
  for _, line in ipairs(lines) do
    if line:find("%S") then
      local n = #line:match("^ *")
      if not indent or n < indent then indent = n end
    end
  end
  for i, line in ipairs(lines) do
    lines[i] = line:sub((indent or 0) + 1)
    if utf8.len(lines[i]) and utf8.len(lines[i]) > WIDTH then
      io.stderr:write(string.format("include: warning: book/code/%s%s, line %d of the listing, is %d characters (a page fits %d)\n",
        file, anchor and ("#" .. anchor) or "", i, utf8.len(lines[i]), WIDTH))
    end
  end
  return table.concat(lines, "\n")
end

function CodeBlock(block)
  local file = block.attributes.include
  if not file then
    return nil
  end
  local from, to = block.attributes.from, block.attributes.to
  if (from == nil) ~= (to == nil) then
    error("include: book/code/" .. file .. ": give from and to together")
  end
  local text = anchor_lines(file, block.attributes.anchor, from, to)
  block.attributes.include = nil
  block.attributes.anchor = nil
  block.attributes.from = nil
  block.attributes.to = nil
  return pandoc.CodeBlock(text, block.attr)
end

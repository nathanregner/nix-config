---@module "lazy"
---@type LazySpec
return {
  "undont/differ.nvim",
  build = function() require("differ.sidecar").install() end,
  cmd = "Differ",
  keys = function()
    local git = require("user.git")
    return {
      { "<leader>dd", "<cmd>Differ<cr>", desc = "Differ Open" },
      {
        "<leader>dm",
        function()
          --- could use main..., but that won't diff with the working tree
          vim.cmd({ cmd = "Differ", args = { git.merge_base(git.default_branch()) } })
        end,
        desc = "Differ Open ma{in,aster}",
      },
      {
        "<leader>db",
        function()
          vim.ui.select(git.branches(), { prompt = "Diff against branch point of:" }, function(branch)
            if not branch then return end
            local base = git.merge_base(branch)
            if not base then
              vim.notify("No merge base with " .. branch, vim.log.levels.ERROR)
              return
            end
            vim.cmd({ cmd = "Differ", args = { base } })
          end)
        end,
        desc = "Differ Open branch point of...",
      },
      {
        "<leader>df",
        function()
          local commit = git.fork_point()
          if not commit then
            vim.notify("No fork point found", vim.log.levels.ERROR)
            return
          end
          vim.cmd({ cmd = "Differ", args = { commit } })
        end,
        desc = "Differ Open fork point",
      },
      { "<leader>du", "<cmd>Differ @{u}<cr>", desc = "Differ Open upstream" },
      { "<leader>dh", "<cmd>Differ log<cr>", desc = "Differ file history" },
    }
  end,
  init = function()
    --- Run `key`; if the cursor couldn't move, continue into the adjacent file.
    ---@param key string
    ---@param direction "next"|"prev"
    ---@param landing string normal-mode keys to position the cursor in the new file
    local function smart_motion(key, direction, landing)
      return function()
        local buf = vim.api.nvim_get_current_buf()
        local before = vim.api.nvim_win_get_cursor(0)
        local count = vim.v.count > 0 and vim.v.count or ""
        vim.cmd.normal({ count .. vim.keycode(key), bang = true })
        if vim.deep_equal(before, vim.api.nvim_win_get_cursor(0)) then
          local ok, view = pcall(function() return require("differ.view").for_buf(buf) end)
          if ok and view and view:step_file(direction) then
            vim.schedule(function() vim.cmd.normal({ landing, bang = true }) end)
          end
        end
      end
    end

    vim.api.nvim_create_autocmd("FileType", {
      group = vim.api.nvim_create_augroup("user.differ", { clear = true }),
      pattern = "differdiff",
      callback = function(ev)
        local buf = ev.buf
        for lhs, spec in pairs({
          ["<C-d>"] = { "next", "gg" },
          ["<C-u>"] = { "prev", "G" },
          ["G"] = { "next", "gg" },
          ["gg"] = { "prev", "G" },
        }) do
          vim.keymap.set("n", lhs, smart_motion(lhs, spec[1], spec[2]), {
            buffer = buf,
            desc = "Differ: " .. lhs .. " or " .. spec[1] .. " file",
          })
        end

        local function goto_hunk(direction)
          return function()
            local view = require("differ.view").for_buf(buf)
            if not view then return end
            view:goto_hunk(direction, {
              fallback = function(dir, keep_focus)
                local history = require("differ.history").current()
                return history ~= nil and history:goto_hunk_fallback(dir, view, keep_focus)
              end,
            })
          end
        end
        local next_hunk, prev_hunk = make_repeatable_move_pair(goto_hunk("next"), goto_hunk("prev"))
        vim.keymap.set("n", "]c", next_hunk, { buffer = buf, desc = "Differ: next hunk" })
        vim.keymap.set("n", "[c", prev_hunk, { buffer = buf, desc = "Differ: previous hunk" })
      end,
    })
  end,
  opts = {
    -- default lines of context around each hunk
    context = 3,
    keymaps = {
      -- bound per diff buffer in the FileType autocmd so they can be made repeatable
      next_hunk = false,
      prev_hunk = false,
      next_file = { "<Tab>", "]f" },
      prev_file = { "<S-Tab>", "[f" },
      -- <Tab> is taken by next_file
      toggle_viewed = "dv",
    },
  },
}

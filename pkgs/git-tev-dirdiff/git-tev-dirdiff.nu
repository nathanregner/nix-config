#!/usr/bin/env nu

const image_extensions = [png jpg jpeg bmp tga hdr exr jxl]

def images [dir: path] {
  glob ($dir | path join "**" "*")
  | where {|f| ($f | path type) in [file symlink] }
  | where {|f| ($f | path parse | get extension | str lowercase) in $image_extensions }
  | each {|f| $f | path relative-to $dir }
}

# tev truncates sidebar names from the left, so the old/new label is a suffix.
# Copies are left in $TMPDIR because a running tev instance may load them after this script exits.
def main [old_dir: path, new_dir: path] {
  let old_dir = $old_dir | path expand
  let new_dir = $new_dir | path expand
  let tmp = mktemp --directory | str trim
  let sides = [
    {label: old, dir: $old_dir}
    {label: new, dir: $new_dir}
  ]

  let copies = $sides
    | each {|side| images $side.dir }
    | flatten
    | uniq
    | sort
    | each {|rel|
      let name = $rel | str replace --all '/' '_' | path parse
      $sides | each {|side|
        let src = $side.dir | path join $rel
        if ($src | path exists) {
          let dest = $tmp | path join $"($name.stem).($side.label).($name.extension)"
          cp $src $dest
          $dest
        }
      }
    }
    | flatten
    | compact

  if ($copies | is-empty) {
    print --stderr "no changed images"
    return
  }

  ^tev ...$copies
}

; Input: installed DisplayVersion in $R0, FindWixInstall's registry key in
; $R6 (empty for NSIS). Only the interactive page sets $WixMode.
; Output: Tauri's -1/0/1 in $R0; preserve the caller's other registers.
; WordFunc::VersionCompare compares dotted numbers, including a fourth field;
; unlike SemverCompare it treats a missing build as zero.
!macro CompareCCFlashVersion wixThreshold wixVersion
  Push $R8
  Push $R9
  StrCpy $R9 "${VERSION}"
  ${If} $R6 != ""
    ${VersionCompare} "$R0" "${wixThreshold}" $R8
    ${If} $R8 != 2
      StrCpy $R9 "${wixVersion}"
    ${EndIf}
  ${EndIf}
  ${VersionCompare} "$R9" "$R0" $R0
  ${IfThen} $R0 = 2 ${|} StrCpy $R0 -1 ${|}
  Pop $R9
  Pop $R8
!macroend

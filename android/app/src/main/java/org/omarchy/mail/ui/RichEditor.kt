package org.omarchy.mail.ui

import android.annotation.SuppressLint
import android.os.Handler
import android.os.Looper
import android.view.ViewGroup
import android.webkit.JavascriptInterface
import android.webkit.WebResourceRequest
import android.webkit.WebView
import android.webkit.WebViewClient
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.rememberScrollState
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.FormatListBulleted
import androidx.compose.material.icons.filled.FormatBold
import androidx.compose.material.icons.filled.FormatClear
import androidx.compose.material.icons.filled.FormatItalic
import androidx.compose.material.icons.filled.FormatListNumbered
import androidx.compose.material.icons.filled.FormatQuote
import androidx.compose.material.icons.filled.FormatUnderlined
import androidx.compose.material.icons.filled.Link
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.viewinterop.AndroidView
import kotlinx.serialization.json.JsonPrimitive

/**
 * Drives a contenteditable WebView. Its HTML and plain text are mirrored into
 * [html] and [text] as the user types.
 */
class RichEditorState(initialHtml: String) {
    var html by mutableStateOf(initialHtml)
        internal set
    var text by mutableStateOf("")
        internal set
    internal var view: WebView? = null
    internal var ready = false
    private val pending = mutableListOf<String>()

    internal fun run(script: String) {
        val web = view
        if (web != null && ready) web.evaluateJavascript(script, null) else pending += script
    }

    internal fun flush() {
        pending.forEach { view?.evaluateJavascript(it, null) }
        pending.clear()
    }

    fun command(name: String, value: String? = null) =
        run("exec(${JsonPrimitive(name)}, ${value?.let { JsonPrimitive(it).toString() } ?: "null"})")

    fun setHtml(value: String) { html = value; run("setHtml(${JsonPrimitive(value)})") }
    fun appendHtml(value: String) = run("appendHtml(${JsonPrimitive(value)})")
    fun focus() = run("focusEnd()")
}

@Composable
fun rememberRichEditorState(initialHtml: String = "") = remember { RichEditorState(initialHtml) }

/** Formatting toolbar plus the editable area. */
@Composable
fun RichEditor(state: RichEditorState, modifier: Modifier = Modifier, minHeight: Dp = 320.dp, placeholder: String = "Message") {
    var linkDialog by remember { mutableStateOf(false) }
    Column(modifier) {
        Row(Modifier.fillMaxWidth().horizontalScroll(rememberScrollState()).padding(horizontal = 4.dp)) {
            IconButton(onClick = { state.command("bold") }) { Icon(Icons.Default.FormatBold, "Bold") }
            IconButton(onClick = { state.command("italic") }) { Icon(Icons.Default.FormatItalic, "Italic") }
            IconButton(onClick = { state.command("underline") }) { Icon(Icons.Default.FormatUnderlined, "Underline") }
            IconButton(onClick = { state.command("insertUnorderedList") }) { Icon(Icons.AutoMirrored.Filled.FormatListBulleted, "Bulleted list") }
            IconButton(onClick = { state.command("insertOrderedList") }) { Icon(Icons.Default.FormatListNumbered, "Numbered list") }
            IconButton(onClick = { state.command("formatBlock", "blockquote") }) { Icon(Icons.Default.FormatQuote, "Quote") }
            IconButton(onClick = { state.run("saveSelection()"); linkDialog = true }) { Icon(Icons.Default.Link, "Link") }
            IconButton(onClick = { state.command("removeFormat"); state.command("unlink") }) { Icon(Icons.Default.FormatClear, "Clear formatting") }
        }
        HorizontalDivider()
        val colors = MaterialTheme.colorScheme
        val textColor = colors.onSurface.toArgb()
        val linkColor = colors.primary.toArgb()
        val hintColor = colors.onSurfaceVariant.toArgb()
        AndroidView(
            modifier = Modifier.fillMaxWidth().heightIn(min = minHeight),
            factory = { context ->
                @SuppressLint("SetJavaScriptEnabled")
                val web = WebView(context).apply {
                    layoutParams = ViewGroup.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                    setBackgroundColor(android.graphics.Color.TRANSPARENT)
                    settings.javaScriptEnabled = true
                    // Nothing in a message being written may reach the network or local files.
                    settings.blockNetworkLoads = true
                    settings.allowFileAccess = false
                    settings.allowContentAccess = false
                    webViewClient = object : WebViewClient() {
                        override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) = true
                        override fun onPageFinished(view: WebView, url: String?) {
                            state.ready = true
                            state.flush()
                        }
                    }
                    val main = Handler(Looper.getMainLooper())
                    addJavascriptInterface(object {
                        @JavascriptInterface
                        fun changed(html: String, text: String) {
                            main.post { state.html = html; state.text = text }
                        }
                    }, "Editor")
                }
                state.view = web
                web.loadDataWithBaseURL(null, editorPage(state.html, css(textColor), css(linkColor), css(hintColor), placeholder),
                    "text/html", "utf-8", null)
                web
            },
            onRelease = { state.view = null; state.ready = false; it.destroy() },
        )
    }
    if (linkDialog) {
        var url by remember { mutableStateOf("https://") }
        AlertDialog(
            onDismissRequest = { linkDialog = false },
            title = { Text("Add link") },
            text = { OutlinedTextField(url, { url = it }, singleLine = true, label = { Text("Address") }) },
            confirmButton = {
                TextButton(enabled = url.length > 8, onClick = {
                    linkDialog = false
                    state.run("restoreSelection()")
                    state.command("createLink", url.trim())
                }) { Text("Add") }
            },
            dismissButton = { TextButton(onClick = { linkDialog = false }) { Text("Cancel") } },
        )
    }
}

private fun css(argb: Int) = "rgba(${(argb shr 16) and 255},${(argb shr 8) and 255},${argb and 255},${((argb ushr 24) / 255.0)})"

/** Escapes plain text for use inside HTML, keeping line breaks. */
fun plainToHtml(text: String): String =
    text.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace("\"", "&quot;").replace("\n", "<br>")

private fun editorPage(initial: String, text: String, link: String, hint: String, placeholder: String) = """
<!doctype html><html><head><meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data: cid:; script-src 'unsafe-inline'">
<style>
html,body{margin:0;padding:0;background:transparent;color:$text;font:16px/1.45 sans-serif}
#e{min-height:280px;padding:12px 16px 40px;outline:none;word-wrap:break-word}
#e:empty:before{content:attr(data-placeholder);color:$hint}
a{color:$link} blockquote{margin:0 0 0 4px;padding-left:10px;border-left:3px solid $hint;color:inherit}
img{max-width:100%;height:auto}
</style></head><body><div id="e" contenteditable="true" data-placeholder="${plainToHtml(placeholder)}"></div>
<script>
const e=document.getElementById('e');let saved=null;
function clean(html){
  const doc=new DOMParser().parseFromString('<body>'+html+'</body>','text/html');
  doc.querySelectorAll('script,iframe,object,embed,style,link,meta,form,input,button,textarea,select,base').forEach(n=>n.remove());
  doc.querySelectorAll('*').forEach(n=>{for(const a of [...n.attributes]){
    const v=a.value.trim().toLowerCase();
    if(a.name.startsWith('on')||((a.name==='href'||a.name==='src')&&(v.startsWith('javascript:')||v.startsWith('data:text'))))n.removeAttribute(a.name);}});
  return doc.body.innerHTML;}
function changed(){Editor.changed(e.innerHTML,e.innerText);}
function setHtml(h){e.innerHTML=clean(h);changed();}
function appendHtml(h){e.insertAdjacentHTML('beforeend',clean(h));changed();}
function exec(c,v){e.focus();if(saved){restoreSelection();}document.execCommand(c,false,v);saved=null;changed();}
function saveSelection(){const s=getSelection();saved=s.rangeCount?s.getRangeAt(0).cloneRange():null;}
function restoreSelection(){if(!saved)return;e.focus();const s=getSelection();s.removeAllRanges();s.addRange(saved);}
function focusEnd(){e.focus();const r=document.createRange();r.selectNodeContents(e);r.collapse(false);const s=getSelection();s.removeAllRanges();s.addRange(r);}
e.addEventListener('input',changed);
e.addEventListener('paste',ev=>{const h=ev.clipboardData.getData('text/html');if(h){ev.preventDefault();document.execCommand('insertHTML',false,clean(h));}});
setHtml(${JsonPrimitive(initial)});
</script></body></html>
"""

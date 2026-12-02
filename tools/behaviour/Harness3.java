import java.util.Arrays;
import org.apache.commons.lang3.*;
import org.apache.commons.lang3.builder.*;

public class Harness3 {
    interface Call { Object run() throws Throwable; }
    static void check(String name, Call call) {
        try { System.out.println(name + " = " + call.run()); }
        catch (Throwable t) { System.out.println(name + " = ERR:" + t.getClass().getSimpleName()); }
    }
    public static void main(String[] args) {
        check("escJava", () -> StringEscapeUtils.escapeJava("a\tb\nc\"d"));
        check("unescJava", () -> StringEscapeUtils.unescapeJava("a\\tb\\u0041"));
        check("escHtml", () -> StringEscapeUtils.escapeHtml4("<a href='x'>&</a>"));
        check("unescHtml", () -> StringEscapeUtils.unescapeHtml4("&lt;p&gt;&amp;"));
        check("escCsv", () -> StringEscapeUtils.escapeCsv("a,\"b\""));
        check("unescCsv", () -> StringEscapeUtils.unescapeCsv("\"a,b\""));
        check("reAll", () -> RegExUtils.replaceAll("a1b2c3", "\\d", "#"));
        check("reRem", () -> RegExUtils.removeAll("a1b2c3", "\\d"));
        check("reFirst", () -> RegExUtils.replaceFirst("a1b2", "\\d", "#"));
        check("cpq", () -> ClassPathUtils.toFullyQualifiedName(Harness3.class, "Foo"));
        check("range", () -> NumberRange.of(1, 10).contains(5));
        check("range2", () -> NumberRange.of(1, 10).getMinimum());
        check("hash", () -> new HashCodeBuilder(17, 37).append(1).append("x").append(true).toHashCode());
        check("hashObj", () -> new HashCodeBuilder().append(new int[]{1, 2, 3}).toHashCode());
        check("equals", () -> new EqualsBuilder().append(1, 1).append("a", "a").isEquals());
        check("equals2", () -> new EqualsBuilder().append(new int[]{1, 2}, new int[]{1, 2}).isEquals());
        check("tostring", () -> new ToStringBuilder(new Object(), ToStringStyle.SHORT_PREFIX_STYLE).append("k", 5).toString());
        check("reflect", () -> ReflectionToStringBuilder.toString(new Sample()));
        check("validate", () -> { Validate.isTrue(1 < 2, "no"); return "ok"; });
        check("validate2", () -> Validate.notNull("x", "msg"));
        check("bitfield", () -> new BitField(0b1010).isSet(3));
        check("numberRange", () -> NumberRange.of(1, 10).contains(11));
        check("strEscape3", () -> StringEscapeUtils.escapeJava("\u00e9\u4e2d"));
        check("hashIntArr", () -> new HashCodeBuilder().append(new int[]{1,2}).toHashCode());
        check("hashLongArr", () -> new HashCodeBuilder().append(new long[]{1L,2L}).toHashCode());
        check("equalsObjArr", () -> new EqualsBuilder().append(new String[]{"a"}, new String[]{"a"}).isEquals());
        check("escXml", () -> StringEscapeUtils.escapeXml10("<a&b>"));
        check("unescXml", () -> StringEscapeUtils.unescapeXml("&lt;a&gt;"));
        check("escEcma", () -> StringEscapeUtils.escapeEcmaScript("a'b\u00e9"));
        check("inclusive", () -> { Validate.inclusiveBetween(1, 10, 5); return "ok"; });
        check("builder3", () -> new ToStringBuilder(new Object(), ToStringStyle.NO_CLASS_NAME_STYLE).append("a", 1).toString());
        check("equalsNull", () -> new EqualsBuilder().append((Object) null, (Object) null).isEquals());
    }
    static class Sample { int a = 7; String s = "hi"; java.util.List<Integer> l = java.util.Arrays.asList(1, 2); }
}

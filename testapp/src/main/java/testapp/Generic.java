package testapp;

import java.io.Serializable;
import java.util.LinkedHashMap;
import java.util.List;
import java.util.Map;

/** Deliberately rich in generic metadata so Signature attributes are non-trivial. */
public final class Generic<T extends Comparable<T> & Serializable> {

    private final Map<String, List<? extends T>> nested;

    public Generic(Map<String, List<? extends T>> nested) {
        this.nested = nested;
    }

    public <R extends T> String describe(List<R> values, T seed) {
        int total = values.size() + (seed == null ? 0 : 1);
        return "total=" + total;
    }

    public int sumAll() {
        int sum = 0;
        for (List<? extends T> values : nested.values()) {
            for (T value : values) {
                if (value instanceof Integer i) {
                    sum += i;
                }
            }
        }
        return sum;
    }

    /** Inner class signatures use the dot-suffix form: Ltestapp/Generic$Pair<TT;TV;>. */
    public static final class Pair<K, V> {
        public final Map<K, List<V>> entries = new LinkedHashMap<>();

        public Map.Entry<K, List<V>> first() {
            return entries.entrySet().iterator().next();
        }
    }
}
